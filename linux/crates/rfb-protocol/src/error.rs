//! Error type for the whole crate. Implemented manually (no `thiserror`)
//! to keep the dependency footprint minimal.

use std::fmt;

/// Everything that can go wrong while talking RFB.
///
/// Every variant is safe to display to a user; passwords and clipboard
/// contents never end up in an error message.
#[derive(Debug)]
pub enum Error {
    /// Underlying socket I/O error.
    Io(std::io::Error),
    /// Establishing the TCP connection timed out (`Config::connect_timeout`).
    ConnectTimeout,
    /// The server closed the connection (EOF) or the stream broke.
    Disconnected,
    /// The peer violated the RFB protocol. The payload is a static
    /// description of the violation.
    Protocol(&'static str),
    /// VNC authentication failed (wrong password or rejected handshake).
    /// The optional server-supplied reason is included when available.
    AuthFailed(String),
    /// The server refused the connection and sent a human readable reason.
    Server(String),
    /// A safety limit (framebuffer size, per-update byte budget, message
    /// sizes, ...) was exceeded. Never a panic: the connection is dropped.
    LimitExceeded(&'static str),
    /// No data arrived within `Config::idle_timeout` while a framebuffer
    /// update request was outstanding.
    IdleTimeout,
    /// Something is on the wire that this client deliberately does not
    /// support (e.g. colour-map pixel formats, unusual security types,
    /// exotic Tight sub-features).
    Unsupported(&'static str),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io(e) => write!(f, "network I/O error: {e}"),
            Error::ConnectTimeout => write!(f, "connection attempt timed out"),
            Error::Disconnected => write!(f, "connection closed by server"),
            Error::Protocol(what) => write!(f, "protocol violation: {what}"),
            Error::AuthFailed(reason) if reason.is_empty() => {
                write!(f, "VNC authentication failed")
            }
            Error::AuthFailed(reason) => write!(f, "VNC authentication failed: {reason}"),
            Error::Server(reason) => write!(f, "server refused connection: {reason}"),
            Error::LimitExceeded(what) => write!(f, "safety limit exceeded: {what}"),
            Error::IdleTimeout => write!(f, "no data within idle timeout"),
            Error::Unsupported(what) => write!(f, "unsupported: {what}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::Io(e)
    }
}
