//! # rfb-protocol
//!
//! GUI-independent core of GlintVNC for Linux: an RFB (VNC) client
//! protocol implementation. Supports the RFB 3.3 / 3.7 / 3.8 handshakes,
//! security types None and VNC authentication (DES implemented in safe
//! Rust with known test vectors), and the framebuffer encodings
//! Raw, CopyRect, RRE, Hextile, ZRLE and Tight (fill / basic-copy /
//! palette / gradient / JPEG — decoded with the pure-Rust `jpeg-decoder`
//! crate). Pseudo-encodings Cursor, DesktopSize, LastRect and LEDState are
//! decoded (the Cursor pseudo-encoding is implemented but deliberately not
//! requested via SetEncodings, because the application renders the cursor
//! the server paints into the framebuffer).
//!
//! ## Robustness contract
//!
//! * `#![forbid(unsafe_code)]`, no `unwrap`/`expect`/`panic!`/direct
//!   indexing on network data — every malformed input becomes an `Err`.
//! * Framebuffer limit: `Config::max_pixels` (application default 16 Mpx).
//! * Per-update limit: 128 MiB of received and/or decompressed data per
//!   framebuffer update ([`Error::LimitExceeded`]). Zlib inflation is fed
//!   at most the rectangle's compressed byte count and is cut off when the
//!   produced output exceeds the budget (`take(limit+1)` semantics).
//! * All rectangle geometry is validated against the current framebuffer
//!   (including CopyRect source regions and hextile subrectangles).
//! * TCP_NODELAY is set; connect is bounded by `Config::connect_timeout`
//!   (5 s) and reads/writes by `Config::idle_timeout` (15 s). The idle
//!   timeout fires when a *full* (non-incremental) framebuffer update
//!   request is outstanding but no data arrives within the window;
//!   incremental requests are exempt, because servers legitimately never
//!   answer them on an unchanged desktop (an idle-but-alive server must
//!   not be dropped). Reads inside a message in flight are always bounded
//!   by `idle_timeout` as well.
//!
//! ## Framebuffer ownership (poll_rgba)
//!
//! [`ReconnectingSession::poll_rgba`] owns the framebuffer internally.
//! Each decoded rectangle is written into the internal buffer first and
//! then copied into the caller-provided `fb` slice (interpreted with the
//! framebuffer's row stride; rows that do not fit the caller slice are
//! clipped, larger slices keep their extra bytes). On
//! [`Event::DesktopSize`] and after (re)connects the whole internal
//! framebuffer is copied with `min(len)` semantics. The internal buffer
//! survives disconnects so the old screen stays renderable until the
//! reconnected server overwrites it.

#![forbid(unsafe_code)]

mod conn;
mod decoders;
mod des;
mod error;
mod fb;
mod pixel;
mod reconnect;
mod session;
mod zlibx;

use std::time::Duration;

pub use des::{encrypt_block, vnc_auth_response, vnc_key_from_password};
pub use error::Error;
pub use pixel::PixelFormat;
pub use reconnect::{next_backoff, ReconnectingSession};
pub use session::Session;

/// Connection parameters for [`Session::connect`] and
/// [`ReconnectingSession::connect`].
#[derive(Clone, Debug)]
pub struct Config {
    pub host: String,
    pub port: u16,
    /// VNC authentication password; `None` means only unauthenticated
    /// security types may be used.
    pub password: Option<String>,
    /// Timeout for DNS-less TCP connect attempts.
    pub connect_timeout: Duration,
    /// Read/write bound once a connection is up; also fires when an
    /// outstanding *full* (non-incremental) framebuffer update request
    /// gets no data in time. Incremental requests are exempt (idle
    /// desktops are legitimately silent).
    pub idle_timeout: Duration,
    /// Maximum framebuffer size in pixels (ServerInit and DesktopSize
    /// pseudo-encoding are validated against this).
    pub max_pixels: u32,
}

/// A rectangle in framebuffer coordinates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub x: u16,
    pub y: u16,
    pub width: u16,
    pub height: u16,
}

/// One unit of protocol progress.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// (Re)connect completed: framebuffer size and desktop name. Emitted by
    /// [`ReconnectingSession`] after a successful automatic reconnect.
    Connected {
        width: u32,
        height: u32,
        name: String,
    },
    /// A rectangle was decoded and copied into the caller's buffer.
    Frame(Rect),
    /// The remote framebuffer was resized.
    DesktopSize {
        width: u32,
        height: u32,
    },
    /// Cursor shape update. `x`/`y` is the hotspot position, the RGBA
    /// pixels already have their alpha mask applied (255 = opaque).
    Cursor {
        x: u16,
        y: u16,
        width: u16,
        height: u16,
        rgba: Vec<u8>,
    },
    Bell,
    /// ServerCutText payload (UTF-8 when valid, else ISO 8859-1
    /// mapped 1:1 to Unicode — see `decode_cut_text` rationale).
    ClipboardText(String),
    /// The connection was lost; the wrapper will start reconnecting.
    Disconnected {
        reason: String,
    },
    /// Automatic reconnect scheduled: attempt number and wait duration.
    ReconnectWait {
        attempt: u32,
        delay: Duration,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_via_public_api() {
        assert!(next_backoff(1) >= Duration::from_millis(500));
        assert!(next_backoff(1) < Duration::from_millis(700));
        assert!(next_backoff(u32::MAX) <= Duration::from_secs(30));
    }
}
