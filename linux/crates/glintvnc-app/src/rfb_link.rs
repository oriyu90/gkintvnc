//! Single boundary module to `rfb-protocol`.
//!
//! All use of the `rfb-protocol` crate is concentrated here so that any API
//! drift from the parallel development of the core crate only needs fixes in
//! this file. The signatures implemented here follow PLAN.md §A:
//!
//! ```text
//! pub struct Config { host, port, password: Option<String>,
//!                     connect_timeout: Duration, idle_timeout: Duration, max_pixels: u32 }
//! pub enum Event { Connected{width,height,name}, Frame(Rect), DesktopSize{width,height},
//!                  Cursor{..}, Bell, ClipboardText(String), Disconnected{reason},
//!                  ReconnectWait{attempt,delay} }
//! impl Session {
//!   connect(&Config) -> Result<Session, Error>;
//!   poll(&mut self, timeout) -> Result<Option<Event>, Error>;
//!   request_update(&mut self, incremental: bool, x, y, w, h);
//!   send_keysym(&mut self, keysym: u32, down: bool);
//!   send_pointer(&mut self, x, y, buttons: u8);
//!   send_clipboard(&mut self, text: &str);
//!   release_all_inputs(&mut self);
//! }
//! pub fn next_backoff(attempt: u32) -> Duration;
//! ReconnectingSession — auto reconnect wrapper (backoff ≤ 30s).
//! ```

use std::time::Duration;

pub use rfb_protocol::{Config, Error, Event, ReconnectingSession};

/// Local framebuffer metadata matching what rfb-protocol writes (RGBA8888).
pub const BYTES_PER_PIXEL: usize = 4;

/// Default limits handed to the protocol core (PLAN §A).
pub const DEFAULT_MAX_PIXELS: u32 = 16_000_000;

pub fn make_config(host: &str, port: u16, password: Option<&str>) -> Config {
    Config {
        host: host.to_string(),
        port,
        password: password.map(|s| s.to_string()),
        connect_timeout: Duration::from_secs(5),
        idle_timeout: Duration::from_secs(15),
        max_pixels: DEFAULT_MAX_PIXELS,
    }
}

/// Fetch the current framebuffer dimensions.
///
/// ASSUMPTION (rfb-protocol): the session exposes its framebuffer size.
pub fn framebuffer_size(session: &ReconnectingSession) -> (u32, u32) {
    session.framebuffer_size()
}

/// Poll the session for one unit of protocol work, writing any decoded pixel
/// rectangles into `fb` (RGBA8888, len == w*h*4 for the *current* size).
///
/// ASSUMPTION (rfb-protocol): `poll` fills a caller-provided RGBA buffer via
/// `poll_rgba`-style API; `Event::Frame(rect)` reports what was written.
pub fn poll(
    session: &mut ReconnectingSession,
    timeout: Duration,
    fb: &mut [u8],
) -> Result<Option<Event>, Error> {
    session.poll_rgba(timeout, fb)
}

/// Poll without copying pixels out (hot path): the decoded rectangle is
/// in the session's internal framebuffer; read it via [`framebuffer`]
/// and copy exactly that rectangle's columns into the display buffer
/// (one copy total instead of internal→scratch→display).
pub fn poll_event(
    session: &mut ReconnectingSession,
    timeout: Duration,
) -> Result<Option<Event>, Error> {
    session.poll_event(timeout)
}

/// The session's decoded framebuffer composite (RGBA8888).
pub fn framebuffer(session: &ReconnectingSession) -> &[u8] {
    session.framebuffer()
}

/// Poll-session pacing hook: true while a requested update still has
/// rectangles to deliver. Requesting again before it clears piles
/// duplicate full-screen updates up on the server (multi-second lag),
/// so the net thread only requests the next update when this is false.
pub fn awaiting_update(session: &ReconnectingSession) -> bool {
    session.awaiting_update()
}

/// Request a full (non-incremental) refresh — the 再描画 button.
pub fn request_full_refresh(session: &mut ReconnectingSession) {
    let (w, h) = framebuffer_size(session);
    session.request_update(false, 0, 0, w as u16, h as u16);
}

/// Half-open connection probe (DEBUG_REPORT R2): a minimal non-incremental
/// `FramebufferUpdateRequest` (1×1 at 0,0). Unlike a full refresh it forces
/// no visible redraw, but every RFB server answers a non-incremental
/// request, so the protocol core's idle timer is re-armed and a silently
/// dead peer is detected within `idle_timeout`.
pub fn request_idle_ping(session: &mut ReconnectingSession) {
    session.request_update(false, 0, 0, 1, 1);
}

pub fn send_keysym(session: &mut ReconnectingSession, keysym: u32, down: bool) {
    session.send_keysym(keysym, down);
}

pub fn send_pointer(session: &mut ReconnectingSession, x: u16, y: u16, buttons: u8) {
    session.send_pointer(x, y, buttons);
}

pub fn send_clipboard(session: &mut ReconnectingSession, text: &str) {
    session.send_clipboard(text);
}

pub fn release_all_inputs(session: &mut ReconnectingSession) {
    session.release_all_inputs();
}

pub fn next_backoff(attempt: u32) -> Duration {
    rfb_protocol::next_backoff(attempt)
}
