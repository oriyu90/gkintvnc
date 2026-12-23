//! Timeout-aware buffered TCP connection with byte accounting.
//!
//! Design notes:
//!
//! * All reads go through a single growable buffer (`rbuf`); decoders ask
//!   for exactly as many bytes as they need via [`Conn::ensure_exact`] and
//!   then borrow them with [`Conn::view`] / release them with
//!   [`Conn::advance`]. This keeps the copy count low and makes bounds
//!   checking explicit.
//! * [`Conn::ensure`] waits at most `first_wait` for the *first* byte when
//!   the buffer is empty (this is the caller's poll timeout) but once a
//!   message has started flowing, a total stall beyond `idle_timeout` is a
//!   hard error, so a malicious server cannot stall us forever by
//!   dribbling a partial message.
//! * Every byte pulled from the socket is charged to the active
//!   [`Budget`]; decompressed bytes are charged by the zlib layer. This
//!   implements the "128 MiB per update" safety limit.

use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant};

use crate::error::Error;

const READ_CHUNK: usize = 64 * 1024;
/// Wait quantum floor; a read timeout of 0 would mean "non-blocking".
const MIN_WAIT: Duration = Duration::from_millis(1);

/// Rolling byte budget charged with received and decompressed data.
#[derive(Debug)]
pub(crate) struct Budget {
    remaining: u64,
}

impl Budget {
    pub fn new(limit: u64) -> Self {
        Budget { remaining: limit }
    }

    pub fn remaining(&self) -> u64 {
        self.remaining
    }

    pub fn charge(&mut self, n: u64) -> Result<(), Error> {
        self.remaining = self
            .remaining
            .checked_sub(n)
            .ok_or(Error::LimitExceeded("update data exceeds per-update limit"))?;
        Ok(())
    }
}

pub(crate) struct Conn {
    stream: TcpStream,
    rbuf: Vec<u8>,
    rpos: usize,
    read_scratch: Vec<u8>,
    idle_timeout: Duration,
    eof: bool,
    last_rx: Instant,
}

impl Conn {
    /// Resolve `host:port` and connect with `connect_timeout`.
    ///
    /// Note: name resolution itself is blocking and outside the timeout
    /// budget (std offers no asynchronous resolver); the timeout strictly
    /// bounds the TCP connect attempts.
    pub fn connect(
        host: &str,
        port: u16,
        connect_timeout: Duration,
        idle_timeout: Duration,
    ) -> Result<Conn, Error> {
        let addrs: Vec<_> = (host, port).to_socket_addrs().map_err(Error::Io)?.collect();
        if addrs.is_empty() {
            return Err(Error::Io(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "host resolved to no addresses",
            )));
        }
        let mut last_err: Option<std::io::Error> = None;
        for addr in addrs {
            match TcpStream::connect_timeout(&addr, connect_timeout) {
                Ok(stream) => {
                    let _ = stream.set_nodelay(true);
                    let _ = stream.set_write_timeout(Some(idle_timeout.max(MIN_WAIT)));
                    return Ok(Conn {
                        stream,
                        rbuf: Vec::with_capacity(READ_CHUNK),
                        rpos: 0,
                        read_scratch: vec![0u8; READ_CHUNK],
                        idle_timeout,
                        eof: false,
                        last_rx: Instant::now(),
                    });
                }
                Err(e) => last_err = Some(e),
            }
        }
        let e = last_err.unwrap_or_else(|| std::io::Error::other("no connect attempt made"));
        if matches!(
            e.kind(),
            std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
        ) {
            Err(Error::ConnectTimeout)
        } else {
            Err(Error::Io(e))
        }
    }

    /// Time of the most recent byte received from the server.
    pub fn last_rx(&self) -> Instant {
        self.last_rx
    }

    fn have(&self) -> usize {
        self.rbuf.len() - self.rpos
    }

    /// Number of bytes currently buffered and not yet consumed.
    pub fn buffered(&self) -> usize {
        self.have()
    }

    fn compact(&mut self) {
        if self.rpos > 0 {
            self.rbuf.drain(..self.rpos);
            self.rpos = 0;
        }
    }

    /// Make sure at least `want` bytes are buffered.
    ///
    /// Returns `Ok(false)` only when nothing at all was buffered or
    /// received within `first_wait` (i.e. "no message available right
    /// now"). Once any data of the pending message is in flight, a total
    /// stall beyond `idle_timeout` returns [`Error::IdleTimeout`]. All
    /// received bytes are charged to `budget`.
    pub fn ensure(
        &mut self,
        want: usize,
        first_wait: Duration,
        budget: &mut Budget,
    ) -> Result<bool, Error> {
        self.ensure_inner(want, first_wait, budget, false)
    }

    /// Like [`Conn::ensure_exact`] (soft "no data" becomes an error), but
    /// socket reads pull up to a full `READ_CHUNK` regardless of `want`.
    ///
    /// Used by the streaming zlib path, which asks for 1 byte at a time:
    /// with plain `ensure` semantics each such call performed a 1-byte
    /// socket read, turning a multi-megabyte ZRLE rectangle into millions
    /// of read syscalls (tens of seconds to first frame against macOS
    /// Screen Sharing). Read-ahead is safe here because this is only
    /// called mid-rectangle, where the budget is the per-update limit;
    /// overshoot into the next rectangle of the same update is buffered
    /// and consumed in order.
    pub fn ensure_ahead(
        &mut self,
        want: usize,
        first_wait: Duration,
        budget: &mut Budget,
    ) -> Result<(), Error> {
        if self.ensure_inner(want, first_wait, budget, true)? {
            Ok(())
        } else {
            Err(Error::IdleTimeout)
        }
    }

    fn ensure_inner(
        &mut self,
        want: usize,
        first_wait: Duration,
        budget: &mut Budget,
        read_ahead: bool,
    ) -> Result<bool, Error> {
        if self.have() >= want {
            return Ok(true);
        }
        if self.eof {
            return Err(Error::Disconnected);
        }
        self.compact();
        let started_empty = self.have() == 0;
        let hard = Instant::now() + self.idle_timeout;
        let mut got_any = false;
        loop {
            if self.have() >= want {
                return Ok(true);
            }
            let now = Instant::now();
            if now >= hard {
                return Err(Error::IdleTimeout);
            }
            let wait = if started_empty && !got_any {
                first_wait.min(hard - now)
            } else {
                hard - now
            };
            let room = if read_ahead {
                READ_CHUNK
            } else {
                want.saturating_sub(self.have()).clamp(1, READ_CHUNK)
            };
            let _ = self.stream.set_read_timeout(Some(wait.max(MIN_WAIT)));
            match self.stream.read(&mut self.read_scratch[..room]) {
                Ok(0) => {
                    self.eof = true;
                    return Err(Error::Disconnected);
                }
                Ok(n) => {
                    budget.charge(n as u64)?;
                    self.rbuf.extend_from_slice(&self.read_scratch[..n]);
                    self.last_rx = Instant::now();
                    got_any = true;
                }
                Err(e)
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) =>
                {
                    if started_empty && !got_any {
                        return Ok(false);
                    }
                    // Partial message in flight: keep waiting until the hard
                    // stall deadline (checked at loop top).
                }
                Err(e) => return Err(Error::Io(e)),
            }
        }
    }

    /// [`Conn::ensure`] where "still nothing after the wait" is an idle
    /// timeout instead of a soft "no data" (used for everything except
    /// message starts).
    pub fn ensure_exact(
        &mut self,
        want: usize,
        wait: Duration,
        budget: &mut Budget,
    ) -> Result<(), Error> {
        if self.ensure(want, wait, budget)? {
            Ok(())
        } else {
            Err(Error::IdleTimeout)
        }
    }

    /// Borrow the next `n` buffered bytes (must have been ensured).
    /// Returns an empty slice on a caller bug rather than panicking;
    /// downstream bounds checks then turn it into an `Err`.
    pub fn view(&self, n: usize) -> &[u8] {
        let end = self.rpos.saturating_add(n);
        self.rbuf.get(self.rpos..end).unwrap_or(&[])
    }

    /// Consume `n` buffered bytes.
    pub fn advance(&mut self, n: usize) {
        let n = n.min(self.have());
        self.rpos += n;
    }

    pub fn read_u8(&mut self, wait: Duration, budget: &mut Budget) -> Result<u8, Error> {
        self.ensure_exact(1, wait, budget)?;
        let b = self
            .rbuf
            .get(self.rpos)
            .copied()
            .ok_or(Error::Protocol("internal: short u8"))?;
        self.advance(1);
        Ok(b)
    }

    pub fn read_u16(&mut self, wait: Duration, budget: &mut Budget) -> Result<u16, Error> {
        self.ensure_exact(2, wait, budget)?;
        let b = self
            .rbuf
            .get(self.rpos..self.rpos + 2)
            .and_then(|s| <[u8; 2]>::try_from(s).ok())
            .ok_or(Error::Protocol("internal: short u16"))?;
        self.advance(2);
        Ok(u16::from_be_bytes(b))
    }

    pub fn read_u32(&mut self, wait: Duration, budget: &mut Budget) -> Result<u32, Error> {
        self.ensure_exact(4, wait, budget)?;
        let b: [u8; 4] = self
            .rbuf
            .get(self.rpos..self.rpos + 4)
            .and_then(|s| <[u8; 4]>::try_from(s).ok())
            .ok_or(Error::Protocol("internal: short u32"))?;
        self.advance(4);
        Ok(u32::from_be_bytes(b))
    }

    /// Read `n` bytes into `dst`, charging them to `budget`.
    pub fn read_into(
        &mut self,
        dst: &mut [u8],
        wait: Duration,
        budget: &mut Budget,
    ) -> Result<(), Error> {
        self.ensure_exact(dst.len(), wait, budget)?;
        let end = self.rpos + dst.len();
        let src = self
            .rbuf
            .get(self.rpos..end)
            .ok_or(Error::Protocol("internal: short read buffer"))?;
        dst.copy_from_slice(src);
        self.advance(dst.len());
        Ok(())
    }

    /// Fill `dst` with exactly `dst.len()` bytes, reading bulk payloads
    /// straight from the socket into `dst` (after draining whatever is
    /// already buffered, to keep stream order).
    ///
    /// Same timeout / budget / EOF semantics as [`Conn::read_into`] with an
    /// `ensure_exact`-style hard deadline, but the bulk of the transfer
    /// skips the `read_scratch` → `rbuf` → `dst` double copy. Raw
    /// rectangles and Tight JPEG input can be megabytes; this halves their
    /// per-rect memory traffic. Only for size-known, budget-validated
    /// payloads — small header reads stay on the buffered path.
    pub fn read_into_direct(&mut self, dst: &mut [u8], budget: &mut Budget) -> Result<(), Error> {
        if dst.is_empty() {
            return Ok(());
        }
        // 1. Drain buffered bytes first (they came earlier on the wire).
        let buffered = self.have().min(dst.len());
        if buffered > 0 {
            let end = self.rpos + buffered;
            let src = self
                .rbuf
                .get(self.rpos..end)
                .ok_or(Error::Protocol("internal: short read buffer"))?;
            dst[..buffered].copy_from_slice(src);
            self.advance(buffered);
        }
        let mut off = buffered;
        if off == dst.len() {
            return Ok(());
        }
        // 2. Read the rest directly from the socket into `dst`. Mid-message
        // semantics: a total stall beyond idle_timeout is an error (the
        // caller has already charged the wire size to the budget before
        // asking, exactly like the buffered `read_into` path).
        let hard = Instant::now() + self.idle_timeout;
        loop {
            if off == dst.len() {
                return Ok(());
            }
            let now = Instant::now();
            if now >= hard {
                return Err(Error::IdleTimeout);
            }
            let room = (dst.len() - off).min(READ_CHUNK);
            let _ = self
                .stream
                .set_read_timeout(Some((hard - now).max(MIN_WAIT)));
            match self.stream.read(&mut dst[off..off + room]) {
                Ok(0) => {
                    self.eof = true;
                    return Err(Error::Disconnected);
                }
                Ok(n) => {
                    budget.charge(n as u64)?;
                    self.last_rx = Instant::now();
                    off += n;
                }
                Err(e)
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) =>
                {
                    // Loop top re-checks the hard deadline.
                }
                Err(e) => return Err(Error::Io(e)),
            }
        }
    }

    pub fn write_all(&mut self, buf: &[u8]) -> Result<(), Error> {
        let mut off = 0usize;
        while off < buf.len() {
            match self.stream.write(&buf[off..]) {
                Ok(0) => {
                    return Err(Error::Io(std::io::Error::new(
                        std::io::ErrorKind::WriteZero,
                        "write returned zero",
                    )));
                }
                Ok(n) => off += n,
                Err(e)
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) =>
                {
                    return Err(Error::Io(e));
                }
                Err(e) => return Err(Error::Io(e)),
            }
        }
        Ok(())
    }
}
