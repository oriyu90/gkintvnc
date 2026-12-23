//! [`ReconnectingSession`]: automatic reconnect wrapper with exponential
//! backoff (PLAN §A) plus the deterministic [`next_backoff`] function.
//!
//! Lifecycle of one connection:
//!
//! ```text
//! poll_rgba ──► Err (protocol/IO) ──► release inputs, keep old framebuffer
//!            ──► next poll: Event::Disconnected
//!            ──► wait next_backoff(attempt) ──► reconnect
//!            ├─ ok ──► restore old framebuffer (top-left), full non-incremental
//!            │         update request, Event::Connected
//!            └─ fail ─► attempt += 1, Event::ReconnectWait { attempt, delay }
//!
//! `Event::ReconnectWait.attempt` is the number of the **upcoming** retry
//! (1 for the first reconnect attempt) and `delay` is exactly
//! `next_backoff(attempt)`. The first wait is reported too: `tear_down`
//! queues `Disconnected` followed by `ReconnectWait { attempt: 1, .. }`.
//! ```
//!
//! While disconnected, the old framebuffer is kept and still copied into
//! the caller's buffer on demand, so the UI can keep showing the last
//! known screen until new pixels arrive after the reconnect.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use crate::error::Error;
use crate::session::Session;
use crate::{Config, Event, Rect};

/// Base delay of the reconnect backoff.
const BACKOFF_BASE_MS: u64 = 500;
/// Upper bound of the reconnect backoff.
const BACKOFF_CAP: Duration = Duration::from_secs(30);

/// Deterministic jitter derived from the attempt number (no RNG).
fn splitmix64(x: u64) -> u64 {
    let mut z = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// Backoff schedule for automatic reconnects: 0.5 s doubling exponentially,
/// capped at 30 s, plus a deterministic jitter of up to one eighth of the
/// base delay (so concurrent clients do not reconnect in lockstep; no RNG
/// is used, the value only depends on `attempt`).
pub fn next_backoff(attempt: u32) -> Duration {
    let exp = attempt.saturating_sub(1).min(6); // 0.5 s << 6 >= cap
    let base = (BACKOFF_BASE_MS << exp).min(BACKOFF_CAP.as_millis() as u64);
    let jitter_range = (base / 8).max(1);
    let jitter = splitmix64(u64::from(attempt)) % jitter_range;
    Duration::from_millis(base + jitter).min(BACKOFF_CAP)
}

/// A session that reconnects itself after failures, preserving the last
/// known framebuffer across disconnects.
pub struct ReconnectingSession {
    cfg: Config,
    session: Option<Session>,
    fb_w: u32,
    fb_h: u32,
    /// Framebuffer of the dead connection, shown until a reconnect
    /// delivers fresh pixels.
    old_fb: Option<Vec<u8>>,
    /// Events queued for delivery on subsequent polls (after the `Err` that
    /// reported the failure itself): `Disconnected`, then the first
    /// `ReconnectWait` (R11: the initial wait was previously silent).
    pending: VecDeque<Event>,
    attempt: u32,
    next_retry: Option<Instant>,
    /// Name used for `Event::Connected` (desktop name, or host before the
    /// first ServerInit has been seen on this wrapper).
    display_name: String,
}

impl ReconnectingSession {
    /// Establish the first connection. On success the session is fully
    /// initialised (ServerInit parsed, pixel format and encodings sent,
    /// first full update requested).
    pub fn connect(cfg: &Config) -> Result<ReconnectingSession, Error> {
        let session = Session::connect(cfg)?;
        let (w, h) = session.framebuffer_size();
        let display_name = session.server_name().to_string();
        Ok(ReconnectingSession {
            cfg: cfg.clone(),
            session: Some(session),
            fb_w: w,
            fb_h: h,
            old_fb: None,
            pending: VecDeque::new(),
            attempt: 0,
            next_retry: None,
            display_name,
        })
    }

    /// Last known framebuffer size (kept across disconnects; `(0, 0)`
    /// before the first successful ServerInit).
    pub fn framebuffer_size(&self) -> (u32, u32) {
        (self.fb_w, self.fb_h)
    }

    /// Desktop name reported by the current (or last) connection.
    pub fn server_name(&self) -> &str {
        &self.display_name
    }

    /// True while a connection is up (as far as this wrapper knows).
    pub fn is_connected(&self) -> bool {
        self.session.is_some() && self.pending.is_empty()
    }

    /// Poll one unit of protocol work.
    ///
    /// Semantics:
    ///
    /// * While connected: waits up to `timeout` for data, decodes at most
    ///   one rectangle per call into the internal framebuffer and copies
    ///   the affected rows into `fb_out` (RGBA8888, expected to be
    ///   `w * h * 4` for the *current* `framebuffer_size()`; shorter
    ///   buffers are clipped, longer ones are left alone beyond the
    ///   framebuffer). Returns `Event::Frame` for the rectangle written.
    /// * On resize (`Event::DesktopSize`) and after (re)connects
    ///   (`Event::Connected`), the whole internal framebuffer is copied
    ///   into `fb_out` (min(len) semantics).
    /// * On a protocol or I/O error the failing call returns `Err` and the
    ///   wrapper switches to the disconnected state; the *next* call
    ///   returns `Event::Disconnected`, after which the wrapper retries
    ///   with `next_backoff` backoff and emits `Event::ReconnectWait` /
    ///   `Event::Connected` events. The old framebuffer stays intact until
    ///   the reconnected server overwrites it.
    pub fn poll_rgba(
        &mut self,
        timeout: Duration,
        fb_out: &mut [u8],
    ) -> Result<Option<Event>, Error> {
        match self.poll_event(timeout)? {
            Some(Event::Frame(rect)) => {
                if let Some(session) = self.session.as_ref() {
                    Self::copy_rect_out(session, fb_out, &rect);
                }
                Ok(Some(Event::Frame(rect)))
            }
            Some(ev @ (Event::Connected { .. } | Event::DesktopSize { .. })) => {
                if let Some(session) = self.session.as_ref() {
                    Self::copy_all_out(session, fb_out);
                }
                Ok(Some(ev))
            }
            other => Ok(other),
        }
    }

    /// Poll one unit of protocol work *without* copying pixels out: the
    /// decoded rectangle lands in the session's internal framebuffer
    /// (read it via [`Self::framebuffer`]). This avoids the second
    /// memcpy (`poll_rgba`'s rect copy into a caller scratch buffer,
    /// which the caller then copied again into its display buffer) on
    /// the hot path — callers with their own framebuffer compositing
    /// copy the rectangle's columns exactly once, directly from
    /// `framebuffer()`. Event semantics (pending queue, teardown,
    /// reconnect) are identical to [`Self::poll_rgba`].
    pub fn poll_event(&mut self, timeout: Duration) -> Result<Option<Event>, Error> {
        if let Some(ev) = self.pending.pop_front() {
            return Ok(Some(ev));
        }
        match self.session.as_mut() {
            Some(session) => match session.poll(timeout) {
                Ok(Some(Event::DesktopSize { width, height })) => {
                    self.fb_w = width;
                    self.fb_h = height;
                    Ok(Some(Event::DesktopSize { width, height }))
                }
                Ok(other) => Ok(other),
                Err(e) => {
                    self.tear_down(&e);
                    Err(e)
                }
            },
            None => Ok(self.poll_disconnected()),
        }
    }

    /// The live session's decoded framebuffer (RGBA8888 composite), or
    /// the preserved framebuffer of the last connection while
    /// disconnected. Empty before the first connection.
    pub fn framebuffer(&self) -> &[u8] {
        match &self.session {
            Some(session) => session.framebuffer(),
            None => self.old_fb.as_deref().unwrap_or(&[]),
        }
    }

    /// Handle one poll while disconnected: retry the connection when its
    /// time has come, otherwise return immediately without blocking.
    /// (No pixel copy: callers read the new session via `framebuffer()`.)
    fn poll_disconnected(&mut self) -> Option<Event> {
        let deadline = self.next_retry?;
        if Instant::now() < deadline {
            return None;
        }
        self.next_retry = None;
        match Session::connect(&self.cfg) {
            Ok(mut session) => {
                if let Some(old) = self.old_fb.take() {
                    session.restore_framebuffer(&old);
                }
                let (w, h) = session.framebuffer_size();
                self.fb_w = w;
                self.fb_h = h;
                self.display_name = session.server_name().to_string();
                // Full resync: incremental update for the whole screen.
                // A fresh connection has no server-side diff state, so an
                // incremental full-screen request returns the complete
                // frame (verified against macOS Screen Sharing and
                // x11vnc-class servers). Incremental also matters for
                // asleep displays: it does not arm the idle timer, so a
                // server that needs tens of seconds to wake its display
                // is waited out on this same connection instead of being
                // killed at the idle timeout and reconnect-looped (each
                // cycle restarting the wake-up and the backoff).
                session.request_update(true, 0, 0, w as u16, h as u16);
                self.session = Some(session);
                self.attempt = 0;
                Some(Event::Connected {
                    width: w,
                    height: h,
                    name: self.display_name.clone(),
                })
            }
            Err(_e) => {
                self.attempt = self.attempt.saturating_add(1);
                let delay = next_backoff(self.attempt);
                self.next_retry = Some(Instant::now() + delay);
                Some(Event::ReconnectWait {
                    attempt: self.attempt,
                    delay,
                })
            }
        }
    }

    /// Enter the disconnected state after `err` from the live session.
    fn tear_down(&mut self, err: &Error) {
        if let Some(session) = self.session.as_mut() {
            // PLAN: disconnecting always releases stuck keys/buttons.
            session.release_all_inputs();
            let (w, h) = session.framebuffer_size();
            let mut data = session.take_framebuffer();
            let keep = (w as usize)
                .saturating_mul(h as usize)
                .saturating_mul(4)
                .min(data.len());
            data.truncate(keep);
            self.old_fb = Some(data);
            self.fb_w = w;
            self.fb_h = h;
        }
        self.session = None;
        // Upcoming retry #1 after next_backoff(1) (R11: attempt/delay pair
        // always describes the same upcoming retry, starting at 1).
        self.attempt = 1;
        let delay = next_backoff(self.attempt);
        self.next_retry = Some(Instant::now() + delay);
        self.pending.push_back(Event::Disconnected {
            reason: err.to_string(),
        });
        self.pending.push_back(Event::ReconnectWait {
            attempt: self.attempt,
            delay,
        });
    }

    /// Copy the rectangle's rows from the live framebuffer into the
    /// caller's buffer. Both sides are interpreted with the framebuffer's
    /// row stride; rows that do not fit the caller's buffer are clipped.
    /// (Associated function so it can borrow the session while the wrapper
    /// itself is mutably borrowed.)
    fn copy_rect_out(session: &Session, out: &mut [u8], rect: &Rect) {
        let (w, _h) = session.framebuffer_size();
        let stride = w as usize * 4;
        if stride == 0 || out.len() < stride {
            return;
        }
        let x = rect.x as usize;
        let y = rect.y as usize;
        let rw = rect.width as usize;
        let rh = rect.height as usize;
        if rw == 0 {
            return;
        }
        let src = session.framebuffer();
        let out_rows = out.len() / stride;
        let rows = rh.min(out_rows.saturating_sub(y));
        for r in 0..rows {
            let at = (y + r) * stride + x * 4;
            let len = rw * 4;
            if let (Some(s), Some(d)) = (src.get(at..at + len), out.get_mut(at..at + len)) {
                d.copy_from_slice(s);
            }
        }
    }

    /// Copy the whole framebuffer into the caller's buffer (min(len)).
    fn copy_all_out(session: &Session, out: &mut [u8]) {
        let data = session.framebuffer();
        let n = data.len().min(out.len());
        if let (Some(s), Some(d)) = (data.get(..n), out.get_mut(..n)) {
            d.copy_from_slice(s);
        }
    }

    /// True while the live session has an unconsumed update outstanding
    /// (false while disconnected).
    pub fn awaiting_update(&self) -> bool {
        self.session.as_ref().is_some_and(|s| s.awaiting_update())
    }

    /// Request a framebuffer update (forwarded to the live connection;
    /// no-op while disconnected).
    pub fn request_update(&mut self, incremental: bool, x: u16, y: u16, w: u16, h: u16) {
        if let Some(s) = self.session.as_mut() {
            s.request_update(incremental, x, y, w, h);
        }
    }

    /// Send a key event (no-op while disconnected).
    pub fn send_keysym(&mut self, keysym: u32, down: bool) {
        if let Some(s) = self.session.as_mut() {
            s.send_keysym(keysym, down);
        }
    }

    /// Send a pointer event (no-op while disconnected).
    pub fn send_pointer(&mut self, x: u16, y: u16, buttons: u8) {
        if let Some(s) = self.session.as_mut() {
            s.send_pointer(x, y, buttons);
        }
    }

    /// Send the clipboard to the server (no-op while disconnected).
    pub fn send_clipboard(&mut self, text: &str) {
        if let Some(s) = self.session.as_mut() {
            s.send_clipboard(text);
        }
    }

    /// Release all tracked keys and pointer buttons (no-op while
    /// disconnected — the connection is already gone).
    pub fn release_all_inputs(&mut self) {
        if let Some(s) = self.session.as_mut() {
            s.release_all_inputs();
        }
    }
}

impl std::fmt::Debug for ReconnectingSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ReconnectingSession")
            .field("size", &self.framebuffer_size())
            .field("connected", &self.session.is_some())
            .field("attempt", &self.attempt)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_shape() {
        // First retry is around half a second.
        let a1 = next_backoff(1);
        assert!(a1 >= Duration::from_millis(500) && a1 < Duration::from_millis(700));
        // Grows monotonically (base doubles, jitter is only ±1/8).
        assert!(next_backoff(2) > a1);
        assert!(next_backoff(3) > next_backoff(2));
        // Deterministic.
        assert_eq!(next_backoff(5), next_backoff(5));
        // Never exceeds the cap, even for absurd attempts.
        for attempt in [10u32, 100, 1000, u32::MAX] {
            assert!(next_backoff(attempt) <= Duration::from_secs(30));
            assert!(next_backoff(attempt) >= Duration::from_millis(500));
        }
    }
}
