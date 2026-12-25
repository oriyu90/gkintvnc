//! Connection profiles and their persistence to
//! `~/.config/glintvnc-linux/config.toml` (XDG_CONFIG_HOME aware).
//!
//! Passwords are NEVER written here (see `secrets.rs` / keyring). A grep-based
//! unit test asserts the serialized TOML never contains a password.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::keymap::{CommandAs, KeymapConfig, Preset};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DisplayScale {
    /// Scale uniformly to fit the window (letterboxed).
    #[default]
    Fit,
    /// 1:1 pixels, scrollbars when larger than the window.
    /// Serializes as "onetoone"; the documented "1:1" spelling (and
    /// "one_to_one") are accepted as aliases on load.
    #[serde(alias = "1:1", alias = "one_to_one")]
    OneToOne,
    /// Non-uniform stretch to fill the window.
    Stretch,
}

impl DisplayScale {
    #[allow(dead_code)] // public parser counterpart; kept for API symmetry
    pub fn as_str(self) -> &'static str {
        match self {
            DisplayScale::Fit => "fit",
            DisplayScale::OneToOne => "1:1",
            DisplayScale::Stretch => "stretch",
        }
    }
    #[allow(dead_code)] // public parser; exercised by unit tests
    pub fn parse(s: &str) -> Option<DisplayScale> {
        match s {
            "fit" | "Fit" => Some(DisplayScale::Fit),
            "1:1" | "one_to_one" | "onetoone" | "1to1" => Some(DisplayScale::OneToOne),
            "stretch" | "Stretch" => Some(DisplayScale::Stretch),
            _ => None,
        }
    }
}

fn default_wheel_multiplier() -> u32 {
    1
}

fn is_default_wheel_multiplier(v: &u32) -> bool {
    *v == default_wheel_multiplier()
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Profile {
    pub name: String,
    pub host: String,
    pub port: u16,
    pub scale: DisplayScale,
    pub auto_reconnect: bool,
    pub clipboard_sync: bool,
    pub send_text_as_unicode: bool,
    /// Wheel presses per notch (1 = one VNC wheel event per notch;
    /// raise it when the remote scrolls too little per notch, e.g.
    /// macOS). 1..=50; omitted (==1) is skipped when serializing, and
    /// configs written before this field existed load as 1.
    #[serde(
        default = "default_wheel_multiplier",
        skip_serializing_if = "is_default_wheel_multiplier"
    )]
    pub wheel_multiplier: u32,
    /// Keyboard preset: us104 / uk105 / jp106 / apple_jp / apple_us
    pub keyboard_preset: String,
    /// apple_jp only: "super" | "ctrl"
    pub command_as: String,
    /// `[keymap]`-style remaps: "KeyA" = "ctrl_l" | "0x1008FF13"
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub remaps: Vec<(String, String)>,
}

impl Profile {
    pub fn new(name: impl Into<String>) -> Profile {
        Profile {
            name: name.into(),
            host: String::new(),
            port: 5900,
            scale: DisplayScale::Fit,
            auto_reconnect: true,
            clipboard_sync: true,
            send_text_as_unicode: true,
            wheel_multiplier: default_wheel_multiplier(),
            keyboard_preset: Preset::default().name().to_string(),
            command_as: CommandAs::default().as_str().to_string(),
            remaps: Vec::new(),
        }
    }

    pub fn preset(&self) -> Preset {
        Preset::from_name(&self.keyboard_preset).unwrap_or_default()
    }

    pub fn command_as(&self) -> CommandAs {
        CommandAs::parse(&self.command_as).unwrap_or_default()
    }

    /// Effective wheel multiplier, clamped to the supported range
    /// (stale/hand-edited configs stay safe).
    pub fn wheel_mult(&self) -> u32 {
        self.wheel_multiplier.clamp(1, 50)
    }

    pub fn keymap_config(&self) -> KeymapConfig {
        KeymapConfig {
            preset: self.preset(),
            command_as: self.command_as(),
            remaps: self.remaps.clone(),
            send_text_as_unicode: self.send_text_as_unicode,
        }
    }

    /// A profile is editable only when it is not currently connected.
    pub fn is_valid(&self) -> Result<(), String> {
        if self.name.trim().is_empty() {
            return Err("プロファイル名が空です".into());
        }
        if self.host.trim().is_empty() {
            return Err("ホスト名が空です".into());
        }
        if !(1..=50).contains(&self.wheel_multiplier) {
            return Err("ホイール倍率は1〜50で指定してください".into());
        }
        Ok(())
    }
}

impl Default for Profile {
    fn default() -> Self {
        Profile::new("新しいプロファイル")
    }
}

/// Startup window size (logical points) used when the config has none.
pub const DEFAULT_WINDOW_SIZE: [f32; 2] = [1024.0, 768.0];
/// Minimum window size (logical points); matches the winit `min_inner_size`.
pub const MIN_WINDOW_SIZE: [f32; 2] = [480.0, 320.0];
/// Sanity cap so a corrupted config cannot request an absurd window.
pub const MAX_WINDOW_SIZE: [f32; 2] = [16384.0, 16384.0];

/// Restore the startup window size (logical points): `saved` from the config
/// (or the default), clamped to sane bounds and to the current monitor when
/// known. Window sizes are stored in logical points so they stay correct
/// across monitor DPI changes.
pub fn restore_window_size(saved: Option<[u32; 2]>, monitor_points: Option<[f64; 2]>) -> [f32; 2] {
    let mut size = saved
        .map(|[w, h]| [w as f32, h as f32])
        .unwrap_or(DEFAULT_WINDOW_SIZE);
    for i in 0..2 {
        size[i] = size[i].clamp(MIN_WINDOW_SIZE[i], MAX_WINDOW_SIZE[i]);
    }
    if let Some([mw, mh]) = monitor_points {
        // Leave room for window decorations / panels; never below the minimum.
        let max_w = (mw as f32 - 40.0).max(MIN_WINDOW_SIZE[0]);
        let max_h = (mh as f32 - 90.0).max(MIN_WINDOW_SIZE[1]);
        size[0] = size[0].min(max_w);
        size[1] = size[1].min(max_h);
    }
    size
}

/// Convert a logical window size to the persisted `[u32; 2]` form.
pub fn window_size_to_saved(size: [f32; 2]) -> [u32; 2] {
    [
        (size[0].round().max(1.0)) as u32,
        (size[1].round().max(1.0)) as u32,
    ]
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ConfigFile {
    pub profiles: Vec<Profile>,
    /// Name of the profile selected in the list.
    pub selected: Option<String>,
    /// Last-used window size [w, h].
    pub window_size: Option<[u32; 2]>,
}

impl ConfigFile {
    pub fn selected_profile(&self) -> Option<&Profile> {
        let sel = self.selected.as_deref()?;
        self.profiles.iter().find(|p| p.name == sel)
    }
}

/// XDG config directory for this app: `$XDG_CONFIG_HOME/glintvnc-linux`,
/// falling back to `$HOME/.config/glintvnc-linux`.
pub fn config_dir() -> Option<PathBuf> {
    if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME") {
        if !xdg.trim().is_empty() {
            return Some(PathBuf::from(xdg).join("glintvnc-linux"));
        }
    }
    let home = std::env::var("HOME").ok()?;
    if home.trim().is_empty() {
        return None;
    }
    Some(PathBuf::from(home).join(".config").join("glintvnc-linux"))
}

pub fn config_path() -> Option<PathBuf> {
    config_dir().map(|d| d.join("config.toml"))
}

/// Load the config file. Missing file → default (one starter profile).
/// Broken file → warning + default rather than abort.
pub fn load() -> (ConfigFile, Vec<String>) {
    let mut warnings = Vec::new();
    let Some(path) = config_path() else {
        return (
            ConfigFile::default(),
            vec!["設定ディレクトリを特定できません (HOME 未設定)".into()],
        );
    };
    let Ok(text) = std::fs::read_to_string(&path) else {
        return (default_config(), warnings);
    };
    match toml::from_str::<ConfigFile>(&text) {
        Ok(mut cfg) => {
            if cfg.profiles.is_empty() {
                cfg.profiles = default_config().profiles;
            }
            (cfg, warnings)
        }
        Err(e) => {
            warnings.push(format!(
                "設定ファイルの読み込みに失敗しました ({}): {e}",
                path.display()
            ));
            (default_config(), warnings)
        }
    }
}

fn default_config() -> ConfigFile {
    let mut cfg = ConfigFile::default();
    cfg.profiles.push(Profile::new("新しいプロファイル"));
    cfg.selected = Some(cfg.profiles[0].name.clone());
    cfg
}

/// Save the config atomically (write temp file in same dir, then rename).
pub fn save(cfg: &ConfigFile) -> Result<(), String> {
    let Some(dir) = config_dir() else {
        return Err("設定ディレクトリを特定できません (HOME 未設定)".into());
    };
    std::fs::create_dir_all(&dir)
        .map_err(|e| format!("{} を作成できません: {e}", dir.display()))?;
    let body = toml::to_string_pretty(cfg).map_err(|e| format!("設定のシリアライズに失敗: {e}"))?;
    let path = dir.join("config.toml");
    let tmp = dir.join(".config.toml.tmp");
    std::fs::write(&tmp, body.as_bytes())
        .map_err(|e| format!("{} への書き込みに失敗: {e}", tmp.display()))?;
    std::fs::rename(&tmp, &path)
        .map_err(|e| format!("{} → {} の置換に失敗: {e}", tmp.display(), path.display()))?;
    log::info!(
        "config saved: {} ({} profiles)",
        path.display(),
        cfg.profiles.len()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_preserves_fields() {
        let mut p = Profile::new("office");
        p.host = "192.168.1.10".into();
        p.port = 5901;
        p.scale = DisplayScale::OneToOne;
        p.auto_reconnect = false;
        p.clipboard_sync = true;
        p.keyboard_preset = "jp106".into();
        p.remaps = vec![
            ("KeyA".into(), "ctrl_l".into()),
            ("F13".into(), "0x1008FF13".into()),
        ];
        let cfg = ConfigFile {
            profiles: vec![p],
            selected: Some("office".into()),
            window_size: Some([1366, 854]),
        };
        let text = toml::to_string_pretty(&cfg).unwrap();
        let cfg2: ConfigFile = toml::from_str(&text).unwrap();
        assert_eq!(cfg2.profiles.len(), 1);
        let p2 = &cfg2.profiles[0];
        assert_eq!(p2.host, "192.168.1.10");
        assert_eq!(p2.port, 5901);
        assert_eq!(p2.scale, DisplayScale::OneToOne);
        assert_eq!(p2.keyboard_preset, "jp106");
        assert_eq!(p2.remaps.len(), 2);
        assert_eq!(cfg2.selected.as_deref(), Some("office"));
        assert_eq!(cfg2.window_size, Some([1366, 854]));
    }

    #[test]
    fn wheel_multiplier_defaults_and_roundtrips() {
        // Old configs without the field load as x1.
        let p: Profile = toml::from_str("name=\"x\"\nhost=\"h\"\nport=5900\n").unwrap();
        assert_eq!(p.wheel_multiplier, 1);
        assert_eq!(p.wheel_mult(), 1);
        assert!(p.is_valid().is_ok());
        // Default (x1) is omitted from serialized TOML.
        let text = toml::to_string_pretty(&p).unwrap();
        assert!(!text.contains("wheel_multiplier"), "got:\n{text}");
        // Non-default round-trips and clamps at use.
        let mut p = Profile::new("x");
        p.host = "h".into();
        p.wheel_multiplier = 5;
        let text = toml::to_string_pretty(&p).unwrap();
        assert!(text.contains("wheel_multiplier = 5"), "got:\n{text}");
        let p2: Profile = toml::from_str(&text).unwrap();
        assert_eq!(p2.wheel_mult(), 5);
        let mut bad = Profile::new("x");
        bad.host = "h".into();
        bad.wheel_multiplier = 99;
        assert_eq!(bad.wheel_mult(), 50, "clamped for use");
        bad.wheel_multiplier = 20;
        assert_eq!(
            bad.wheel_mult(),
            20,
            "values above the old 10x cap are kept"
        );
        assert!(bad.is_valid().is_ok(), "20 is within the 1..=50 range");
        bad.wheel_multiplier = 99;
        assert!(bad.is_valid().is_err(), "out-of-range rejected at save");
        bad.wheel_multiplier = 0;
        assert_eq!(bad.wheel_mult(), 1);
        assert!(bad.is_valid().is_err());
    }

    /// PLAN: 「パスワードを TOML/ログ/引数に書かないこと (テストで確認)」
    #[test]
    fn serialized_config_never_contains_passwords() {
        let mut p = Profile::new("sec");
        p.host = "vnc.example.com".into();
        let cfg = ConfigFile {
            profiles: vec![p],
            selected: None,
            window_size: None,
        };
        let text = toml::to_string_pretty(&cfg).unwrap();
        for banned in ["password", "passwd", "secret"] {
            assert!(
                !text.to_lowercase().contains(banned),
                "TOML contains {banned}:\n{text}"
            );
        }
        // And structurally: no field exists for it.
        assert!(!serde_field_names::<Profile>()
            .iter()
            .any(|f| f.contains("pass")));
    }

    fn serde_field_names<T: serde::Serialize + Default>() -> Vec<String> {
        // Serialize an empty-ish value and look at top-level keys we control.
        let p = T::default();
        let v = toml::Value::try_from(&p).unwrap();
        match v {
            toml::Value::Table(t) => t.keys().cloned().collect(),
            _ => vec![],
        }
    }

    #[test]
    fn display_scale_parse() {
        for s in ["fit", "1:1", "stretch", "Fit"] {
            assert!(DisplayScale::parse(s).is_some(), "{s}");
        }
        assert!(DisplayScale::parse("xxx").is_none());
    }

    #[test]
    fn display_scale_toml_accepts_documented_spellings() {
        // config.example.toml documents "1:1"; older files written by the
        // app contain "onetoone". Both must load.
        for spelling in ["fit", "1:1", "onetoone", "one_to_one", "stretch"] {
            let toml_str =
                format!("name = \"t\"\nhost = \"h\"\nport = 5900\nscale = \"{spelling}\"\n");
            let p: Profile = toml::from_str(&toml_str).expect("profile TOML loads");
            assert_eq!(
                p.scale.as_str(),
                DisplayScale::parse(spelling).unwrap().as_str()
            );
        }
    }

    #[test]
    fn restore_window_size_defaults_without_saved_value() {
        assert_eq!(restore_window_size(None, None), DEFAULT_WINDOW_SIZE);
        assert_eq!(
            restore_window_size(None, Some([3840.0, 2160.0])),
            DEFAULT_WINDOW_SIZE
        );
    }

    #[test]
    fn restore_window_size_passes_saved_through() {
        assert_eq!(restore_window_size(Some([640, 480]), None), [640.0, 480.0]);
        assert_eq!(
            restore_window_size(Some([1600, 900]), Some([3840.0, 2160.0])),
            [1600.0, 900.0]
        );
    }

    #[test]
    fn restore_window_size_clamps_insane_values() {
        // Too small → the minimum.
        assert_eq!(restore_window_size(Some([0, 0]), None), MIN_WINDOW_SIZE);
        assert_eq!(restore_window_size(Some([10, 5]), None), MIN_WINDOW_SIZE);
        // Too large → the sanity cap.
        let clamped = restore_window_size(Some([u32::MAX, u32::MAX]), None);
        assert_eq!(clamped, MAX_WINDOW_SIZE);
    }

    #[test]
    fn restore_window_size_clamps_to_monitor() {
        // Larger than the monitor → shrunk with room for decorations.
        assert_eq!(
            restore_window_size(Some([1920, 1080]), Some([1920.0, 1080.0])),
            [1880.0, 990.0]
        );
        // Tiny monitor → never below the minimum.
        assert_eq!(
            restore_window_size(Some([640, 480]), Some([300.0, 200.0])),
            MIN_WINDOW_SIZE
        );
        // Degenerate monitor size (unknown) → minimum.
        assert_eq!(
            restore_window_size(Some([640, 480]), Some([0.0, 0.0])),
            MIN_WINDOW_SIZE
        );
    }

    #[test]
    fn window_size_saved_rounding() {
        assert_eq!(window_size_to_saved([1023.6, 480.2]), [1024, 480]);
        assert_eq!(window_size_to_saved([0.2, 0.0]), [1, 1]);
        assert_eq!(window_size_to_saved([1366.0, 854.0]), [1366, 854]);
    }

    #[test]
    fn load_missing_file_returns_default() {
        // Serialise env access with the other XDG test.
        static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _g = LOCK.lock().unwrap();
        // In tests HOME/XDG point elsewhere; config.toml likely missing there.
        // We only assert this does not panic and yields >=1 profile.
        let (cfg, _) = load();
        assert!(!cfg.profiles.is_empty());
    }

    #[test]
    fn save_and_load_roundtrip_with_xdg() {
        let dir = tempfile::tempdir().unwrap();
        // SAFETY(test): tests run in one process; set env vars without parallelism.
        // (This test group uses a mutex in the integration test; unit tests here
        // only read env once — keep this test single-threaded via a lock below.)
        static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _g = LOCK.lock().unwrap();
        std::env::set_var("XDG_CONFIG_HOME", dir.path());
        let mut cfg = default_config();
        cfg.profiles[0].host = "example.test".into();
        save(&cfg).unwrap();
        assert!(config_path().unwrap().exists());
        let (cfg2, warns) = load();
        assert!(warns.is_empty(), "{warns:?}");
        assert_eq!(cfg2.profiles[0].host, "example.test");
        std::env::remove_var("XDG_CONFIG_HOME");
    }
}
