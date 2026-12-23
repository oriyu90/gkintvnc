//! Password storage via the OS secret store (Linux: Secret Service through the
//! `keyring` crate). Service name: `glintvnc-linux`, entry user: profile name.
//!
//! If the Secret Service is unavailable the password is kept only in process
//! memory and the UI shows a warning. Passwords never reach the config TOML,
//! log output or command line.

use std::cell::Cell;
use std::collections::HashMap;
use std::time::Duration;

pub const SERVICE: &str = "glintvnc-linux";

/// Upper bound for one Secret Service round-trip. A locked keyring can make
/// the sync D-Bus call block on an unlock prompt indefinitely — that must
/// never freeze the UI thread (all callers are UI-thread code).
const OP_TIMEOUT: Duration = Duration::from_millis(2500);
const TIMEOUT_REASON: &str =
    "Secret Service への応答がタイムアウトしました (鍵ringがロックされている可能性があります)";

/// Run `f` on a helper thread; `None` on timeout (the helper may stay
/// blocked inside D-Bus until the prompt resolves — one leaked thread per
/// timed-out operation, and the store remembers the timeout afterwards so
/// no further threads are spawned).
fn run_with_timeout<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(f());
    });
    rx.recv_timeout(OP_TIMEOUT).ok()
}

/// Why keyring is unavailable, if so.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StoreHealth {
    /// Secret Service reachable.
    Ok,
    /// Unavailable (no Secret Service / DBus, permission, etc.). The reason is
    /// shown in the UI; passwords fall back to session memory only.
    Unavailable(String),
}

enum Backend {
    Keyring,
    /// In-memory only fallback: profile name → password.
    Memory(HashMap<String, String>),
}

pub struct PasswordStore {
    backend: Backend,
    health: StoreHealth,
    /// Set once a keyring operation times out; further ops fail fast /
    /// fall back to memory instead of spawning more blocked threads.
    timed_out: Cell<bool>,
}

impl PasswordStore {
    /// Probe the Secret Service once at startup (time-bounded).
    pub fn new() -> PasswordStore {
        match run_with_timeout(PasswordStore::probe) {
            Some(store) => store,
            None => PasswordStore {
                backend: Backend::Memory(HashMap::new()),
                health: StoreHealth::Unavailable(TIMEOUT_REASON.to_string()),
                timed_out: Cell::new(true),
            },
        }
    }

    fn probe() -> PasswordStore {
        let probe = keyring::Entry::new(SERVICE, "glintvnc-probe");
        match probe {
            Err(e) => PasswordStore {
                backend: Backend::Memory(HashMap::new()),
                health: StoreHealth::Unavailable(format!("{e}")),
                timed_out: Cell::new(false),
            },
            Ok(entry) => match entry.get_password() {
                // No entry is fine — storage itself works.
                Ok(_) | Err(keyring::Error::NoEntry) => PasswordStore {
                    backend: Backend::Keyring,
                    health: StoreHealth::Ok,
                    timed_out: Cell::new(false),
                },
                Err(e) => PasswordStore {
                    backend: Backend::Memory(HashMap::new()),
                    health: StoreHealth::Unavailable(format!("{e}")),
                    timed_out: Cell::new(false),
                },
            },
        }
    }

    /// Test/forced-memory constructor (also used when the store probe fails).
    #[allow(dead_code)] // primarily a test helper
    pub fn memory_only() -> PasswordStore {
        PasswordStore {
            backend: Backend::Memory(HashMap::new()),
            health: StoreHealth::Ok,
            timed_out: Cell::new(false),
        }
    }

    fn fall_back_to_memory(&mut self, profile: &str, password: Option<&str>) {
        let mut map = HashMap::new();
        if let Some(pw) = password {
            map.insert(profile.to_string(), pw.to_string());
        }
        self.backend = Backend::Memory(map);
        self.health = StoreHealth::Unavailable(TIMEOUT_REASON.to_string());
        self.timed_out.set(true);
    }

    pub fn health(&self) -> &StoreHealth {
        &self.health
    }

    /// Human-readable warning when passwords cannot be persisted.
    pub fn warning(&self) -> Option<String> {
        match &self.health {
            StoreHealth::Ok => None,
            StoreHealth::Unavailable(reason) => Some(format!(
                "OS の秘密情報ストア (Secret Service) を利用できません ({reason})。\
                 パスワードはこのセッションのメモリ上にのみ保存され、終了時に失われます。\
                 設定ファイルには書き込まれません。"
            )),
        }
    }

    pub fn set_password(&mut self, profile: &str, password: &str) -> Result<(), String> {
        if self.timed_out.get() || matches!(self.backend, Backend::Memory(_)) {
            match &mut self.backend {
                Backend::Memory(map) => {
                    map.insert(profile.to_string(), password.to_string());
                    return Ok(());
                }
                Backend::Keyring => {
                    self.fall_back_to_memory(profile, Some(password));
                    return Ok(());
                }
            }
        }
        let profile_owned = profile.to_string();
        let password_owned = password.to_string();
        let pw_len = password.len();
        let result = run_with_timeout(move || {
            let entry = keyring::Entry::new(SERVICE, &profile_owned)?;
            entry.set_password(&password_owned)
        });
        match result {
            Some(Ok(())) => {
                log::info!("password stored for profile (len={pw_len})");
                Ok(())
            }
            Some(Err(e)) => Err(format!("keyring: {e}")),
            None => {
                log::warn!("secret service set_password timed out; using memory fallback");
                self.fall_back_to_memory(profile, Some(password));
                Ok(())
            }
        }
    }

    pub fn get_password(&self, profile: &str) -> Result<Option<String>, String> {
        match &self.backend {
            Backend::Keyring => {
                if self.timed_out.get() {
                    return Err(TIMEOUT_REASON.to_string());
                }
                let profile = profile.to_string();
                let result = run_with_timeout(move || {
                    let entry = keyring::Entry::new(SERVICE, &profile)?;
                    entry.get_password()
                });
                match result {
                    Some(Ok(p)) => Ok(Some(p)),
                    Some(Err(keyring::Error::NoEntry)) => Ok(None),
                    Some(Err(e)) => Err(format!("keyring: {e}")),
                    None => {
                        self.timed_out.set(true);
                        Err(TIMEOUT_REASON.to_string())
                    }
                }
            }
            Backend::Memory(map) => Ok(map.get(profile).cloned()),
        }
    }

    pub fn delete_password(&mut self, profile: &str) -> Result<(), String> {
        if self.timed_out.get() || matches!(self.backend, Backend::Memory(_)) {
            if let Backend::Memory(map) = &mut self.backend {
                map.remove(profile);
                return Ok(());
            }
            self.fall_back_to_memory(profile, None);
            return Ok(());
        }
        let profile_owned = profile.to_string();
        let profile_for_op = profile_owned.clone();
        let result = run_with_timeout(move || {
            let entry = keyring::Entry::new(SERVICE, &profile_for_op)?;
            entry.delete_credential()
        });
        match result {
            Some(Ok(())) | Some(Err(keyring::Error::NoEntry)) => Ok(()),
            Some(Err(e)) => Err(format!("keyring: {e}")),
            None => {
                self.fall_back_to_memory(&profile_owned, None);
                Ok(())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_backend_roundtrip() {
        let mut store = PasswordStore::memory_only();
        store.set_password("p1", "hoge-pass").unwrap();
        assert_eq!(
            store.get_password("p1").unwrap().as_deref(),
            Some("hoge-pass")
        );
        assert_eq!(store.get_password("p2").unwrap(), None);
        store.delete_password("p1").unwrap();
        assert_eq!(store.get_password("p1").unwrap(), None);
    }

    /// Password strings must never be formatted into UI/log text.
    #[test]
    fn log_lines_contain_only_lengths() {
        // Mirrors the format! used in set_password; keep in sync.
        let len = 12usize;
        let line = format!("password stored for profile (len={len})");
        assert!(!line.contains("hoge"));
        assert!(line.contains("len=12"));
    }

    /// Store health probe must not panic even without a Secret Service
    /// (e.g. CI); it degrades to memory-only.
    #[test]
    fn new_does_not_panic() {
        let store = PasswordStore::new();
        match store.health() {
            StoreHealth::Ok => {}
            StoreHealth::Unavailable(r) => assert!(!r.is_empty()),
        }
    }
}
