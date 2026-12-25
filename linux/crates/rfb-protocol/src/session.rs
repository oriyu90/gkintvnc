//! Single-connection RFB session state machine (PLAN §A `Session`).
//!
//! Handshake (RFB 3.3 / 3.7 / 3.8, security None or VNC authentication),
//! then the normal protocol: frame-buffer updates are decoded into an
//! internal RGBA framebuffer, one rectangle per [`Session::poll`] call, and
//! input events are written to the wire. All network data is validated;
//! malformed input produces `Err`, never a panic.

use std::time::Duration;

use crate::conn::{Budget, Conn};
use crate::decoders::{self, Dec, Outcome, RectHeader};
use crate::error::Error;
use crate::fb::Framebuffer;
use crate::pixel::{PixelFormat, RGBA8888_LE};
use crate::zlibx::ZStream;
use crate::{Config, Event, Rect};

/// Safety limits (see PLAN §A: 16 Mpx framebuffer, 128 MiB per update).
pub(crate) const UPDATE_BYTE_LIMIT: u64 = 128 * 1024 * 1024;
pub(crate) const MAX_CLIPBOARD: u32 = 8 * 1024 * 1024;
const MAX_NAME: u32 = 64 * 1024;
const MAX_REASON: u32 = 4 * 1024;
/// Budget for plain message headers between updates.
const HEADER_BUDGET: u64 = 64 * 1024;

/// Encodings we advertise in SetEncodings, in preference order.
///
/// RFC 6143 §7.5.2: the server *may* use the order as a preference hint.
/// Modern, well-compressing encodings come first (ZRLE, Tight, Hextile),
/// then the legacy ones (CopyRect, Raw, RRE — RRE also being the worst-case
/// DoS surface), then the pseudo-encodings. Advertising RRE/RAW first would
/// push preference-weighting servers onto poor compression (DEBUG_REPORT R8).
///
/// The Cursor pseudo-encoding is deliberately *not* requested: the
/// application renders the cursor the server paints into the framebuffer
/// (see glintvnc-app `net.rs`); requesting Cursor would stop the server
/// from doing that while the app has no local cursor rendering. The
/// decoder for Cursor rectangles is still implemented and tested.
const ADVERTISED_ENCODINGS: [i32; 8] = [
    decoders::ENC_ZRLE,
    decoders::ENC_TIGHT,
    decoders::ENC_HEXTILE,
    decoders::ENC_COPYRECT,
    decoders::ENC_RAW,
    decoders::ENC_RRE,
    decoders::ENC_DESKTOP_SIZE,
    decoders::ENC_LAST_RECT,
];

#[derive(Debug)]
enum MsgState {
    /// Waiting for the next server message.
    Idle,
    /// Inside a FramebufferUpdate with this many rectangles left.
    Update { rects_left: u16 },
    /// Reading (and discarding) a SetColourMapEntries body.
    ColourMap { bytes_left: u64 },
    /// Reading a ServerCutText body.
    CutText { len: u32 },
}

/// An initialised, connected RFB session over one TCP connection.
pub struct Session {
    conn: Conn,
    pf: PixelFormat,
    fb: Framebuffer,
    name: String,
    msg: MsgState,
    budget: Budget,
    zrle: ZStream,
    tight: [ZStream; 4],
    /// Reusable per-rectangle staging buffers (decode hot path performs no
    /// heap allocations after warm-up; see [`decoders::Scratch`]).
    scratch: decoders::Scratch,
    idle_timeout: Duration,
    max_pixels: u32,
    awaiting_update: bool,
    /// The outstanding update request was non-incremental (a full refresh).
    /// Only such requests are guaranteed an answer by every RFB server, so
    /// only they arm the idle timer: an incremental request on an idle
    /// desktop is legitimately never answered (servers must not send
    /// unsolicited updates), and timing that out would drop idle sessions.
    awaiting_full: bool,
    pressed_keys: Vec<u32>,
    pointer_buttons: u8,
    pointer_pos: (u16, u16),
}

impl Session {
    /// Connect, negotiate, read ServerInit, request our pixel format and
    /// encodings, and queue the first full (non-incremental) update.
    pub fn connect(cfg: &Config) -> Result<Session, Error> {
        let mut conn = Conn::connect(&cfg.host, cfg.port, cfg.connect_timeout, cfg.idle_timeout)?;
        let mut budget = Budget::new(HEADER_BUDGET);
        let wait = cfg.idle_timeout;

        // ---- ProtocolVersion handshake ------------------------------------
        conn.ensure_exact(12, wait, &mut budget)?;
        let version = {
            let v: [u8; 12] = conn
                .view(12)
                .try_into()
                .map_err(|_| Error::Protocol("internal: short version"))?;
            conn.advance(12);
            if v[0..4] != *b"RFB " || v[11] != b'\n' || &v[4..7] != b"003" {
                return Err(Error::Protocol("bad ProtocolVersion handshake"));
            }
            match v[10] {
                b'3' => 3u8,
                b'7' => 7,
                b'8' => 8,
                // Unknown 3.x minor versions must be treated as 3.3 (RFC).
                _ => 3,
            }
        };
        conn.write_all(format!("RFB 003.00{version}\n").as_bytes())?;

        // ---- Security handshake -------------------------------------------
        let security = match version {
            3 => {
                let t = conn.read_u32(wait, &mut budget)?;
                if t == 0 {
                    return Err(Error::Server(read_reason(&mut conn, wait, &mut budget)?));
                }
                t
            }
            _ => {
                let count = conn.read_u8(wait, &mut budget)?;
                if count == 0 {
                    return Err(Error::Server(read_reason(&mut conn, wait, &mut budget)?));
                }
                let mut types = Vec::with_capacity(usize::from(count));
                for _ in 0..count {
                    types.push(conn.read_u8(wait, &mut budget)?);
                }
                // Negotiation: prefer VNC authentication when a password is
                // configured, otherwise fall back to None. Anything else is
                // refused.
                let chosen = if cfg.password.is_some() && types.contains(&2) {
                    2u8
                } else if types.contains(&1) {
                    1u8
                } else if types.contains(&2) {
                    2u8 // no password configured -> clear AuthFailed below
                } else {
                    return Err(Error::Unsupported("no supported security type"));
                };
                conn.write_all(&[chosen])?;
                u32::from(chosen)
            }
        };

        // ---- Security type specific handshaking ---------------------------
        match security {
            1 => {}
            2 => {
                let Some(password) = cfg.password.as_deref() else {
                    return Err(Error::AuthFailed(
                        "server requires VNC authentication but no password is configured"
                            .to_string(),
                    ));
                };
                let mut challenge = [0u8; 16];
                conn.read_into(&mut challenge, wait, &mut budget)?;
                let response = crate::des::vnc_auth_response(password.as_bytes(), &challenge);
                conn.write_all(&response)?;
                // All protocol versions send a SecurityResult for VNC auth.
                // A server that closes the connection right here failed the
                // authentication (3.3/3.7 style failure).
                if conn.ensure_exact(4, wait, &mut budget).is_err() {
                    return Err(Error::AuthFailed(String::new()));
                }
                let result = conn.read_u32(wait, &mut budget)?;
                if result != 0 {
                    // Authentication has already failed — whatever happens
                    // while reading the optional reason is irrelevant to the
                    // error class. A 3.8 server may send SecurityResult = 1
                    // and close immediately without a reason string (R6);
                    // that must still be AuthFailed, not a bare EOF error.
                    let reason = if version == 8 {
                        read_reason(&mut conn, wait, &mut budget).unwrap_or_default()
                    } else {
                        String::new()
                    };
                    return Err(Error::AuthFailed(reason));
                }
            }
            _ => {
                return Err(Error::Unsupported("unsupported security type"));
            }
        }
        // RFB 3.8 always sends SecurityResult, even for security type None.
        if version == 8 && security == 1 {
            let result = conn.read_u32(wait, &mut budget)?;
            if result != 0 {
                return Err(Error::Server(read_reason(&mut conn, wait, &mut budget)?));
            }
        }

        // ---- ClientInit / ServerInit --------------------------------------
        conn.write_all(&[1])?; // shared session
        conn.ensure_exact(24, wait, &mut budget)?;
        let header: [u8; 24] = conn
            .view(24)
            .try_into()
            .map_err(|_| Error::Protocol("internal: short ServerInit"))?;
        conn.advance(24);
        let width = u16::from_be_bytes([header[0], header[1]]);
        let height = u16::from_be_bytes([header[2], header[3]]);
        let server_pf = PixelFormat {
            bits_per_pixel: header[4],
            depth: header[5],
            big_endian: header[6] != 0,
            true_colour: header[7] != 0,
            red_max: u16::from_be_bytes([header[8], header[9]]),
            green_max: u16::from_be_bytes([header[10], header[11]]),
            blue_max: u16::from_be_bytes([header[12], header[13]]),
            red_shift: header[14],
            green_shift: header[15],
            blue_shift: header[16],
        };
        server_pf.validate()?;
        let name_len = u32::from_be_bytes([header[20], header[21], header[22], header[23]]);
        if name_len > MAX_NAME {
            return Err(Error::LimitExceeded("server name too long"));
        }
        let mut name_bytes = vec![0u8; name_len as usize];
        conn.read_into(&mut name_bytes, wait, &mut budget)?;
        let name = String::from_utf8_lossy(&name_bytes).into_owned();

        if u64::from(width) * u64::from(height) > u64::from(cfg.max_pixels) {
            return Err(Error::LimitExceeded("framebuffer exceeds max_pixels"));
        }

        // ---- Our configuration of the session ------------------------------
        conn.write_all(&set_pixel_format_message(&RGBA8888_LE))?;
        let mut enc_msg = Vec::with_capacity(4 + ADVERTISED_ENCODINGS.len() * 4);
        enc_msg.push(2); // SetEncodings
        enc_msg.push(0); // one padding byte (RFC 6143 §7.5.2)
        enc_msg.extend_from_slice(&(ADVERTISED_ENCODINGS.len() as u16).to_be_bytes());
        for &enc in &ADVERTISED_ENCODINGS {
            enc_msg.extend_from_slice(&enc.to_be_bytes());
        }
        conn.write_all(&enc_msg)?;
        // First full update request.
        conn.write_all(&update_request_message(false, 0, 0, width, height))?;

        let fb = Framebuffer::new(u32::from(width), u32::from(height), cfg.max_pixels)?;
        Ok(Session {
            conn,
            pf: RGBA8888_LE,
            fb,
            name,
            msg: MsgState::Idle,
            budget: Budget::new(HEADER_BUDGET),
            zrle: ZStream::new(),
            tight: [
                ZStream::new(),
                ZStream::new(),
                ZStream::new(),
                ZStream::new(),
            ],
            scratch: decoders::Scratch::default(),
            idle_timeout: cfg.idle_timeout,
            max_pixels: cfg.max_pixels,
            awaiting_update: true,
            // The first request (sent above) is non-incremental.
            awaiting_full: true,
            pressed_keys: Vec::new(),
            pointer_buttons: 0,
            pointer_pos: (0, 0),
        })
    }

    /// Current framebuffer dimensions.
    pub fn framebuffer_size(&self) -> (u32, u32) {
        (self.fb.width(), self.fb.height())
    }

    /// Desktop name reported by the server.
    pub fn server_name(&self) -> &str {
        &self.name
    }

    /// The decoded framebuffer (RGBA8888, `w * h * 4` bytes).
    pub fn framebuffer(&self) -> &[u8] {
        self.fb.data()
    }

    /// Copy the framebuffer into `dst` (at most `dst.len()` bytes).
    pub fn copy_framebuffer_into(&self, dst: &mut [u8]) {
        let n = dst.len().min(self.fb.data().len());
        if let (Some(src), Some(d)) = (self.fb.data().get(..n), dst.get_mut(..n)) {
            d.copy_from_slice(src);
        }
    }

    /// Take ownership of the framebuffer bytes (used by the reconnect
    /// wrapper to preserve the last frame across a disconnect).
    pub(crate) fn take_framebuffer(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.fb).into_data()
    }

    /// Seed the framebuffer with previous content (top-left preserved).
    pub(crate) fn restore_framebuffer(&mut self, old: &[u8]) {
        self.fb.restore(old);
    }

    /// Wait up to `timeout` for the next unit of protocol work.
    ///
    /// Returns `Ok(None)` when nothing arrived within `timeout`, one event
    /// otherwise (typically one decoded rectangle). Once a message is in
    /// flight it is always completed before returning, bounded by
    /// `idle_timeout`.
    pub fn poll(&mut self, timeout: Duration) -> Result<Option<Event>, Error> {
        // Idle detection: a *full* (non-incremental) update request is
        // outstanding but the server has sent nothing at all within
        // idle_timeout. Incremental requests are deliberately excluded:
        // every server answers a full request, but an incremental request
        // on an unchanged desktop is legitimately never answered, so an
        // idle-but-alive server must not be timed out.
        if self.awaiting_full && self.conn.last_rx().elapsed() > self.idle_timeout {
            return Err(Error::IdleTimeout);
        }
        loop {
            match self.msg {
                MsgState::Idle => {
                    if !self.conn.ensure(1, timeout, &mut self.budget)? {
                        return Ok(None);
                    }
                    let msg_type = self.conn.read_u8(timeout, &mut self.budget)?;
                    // Every server message starts with a fresh header
                    // budget: small messages (Bell, …) must not accumulate
                    // against one another until an update resets it, or a
                    // chatty server would falsely trip the limit.
                    self.budget = Budget::new(HEADER_BUDGET);
                    match msg_type {
                        0 => {
                            // FramebufferUpdate: pad + rect count.
                            let _pad = self.conn.read_u8(self.idle_timeout, &mut self.budget)?;
                            let n = self.conn.read_u16(self.idle_timeout, &mut self.budget)?;
                            self.budget = Budget::new(UPDATE_BYTE_LIMIT);
                            if n == 0 {
                                self.awaiting_update = false;
                                self.awaiting_full = false;
                                self.msg = MsgState::Idle;
                                continue;
                            }
                            self.msg = MsgState::Update { rects_left: n };
                        }
                        1 => {
                            // SetColourMapEntries: parse and discard.
                            let _pad = self.conn.read_u8(self.idle_timeout, &mut self.budget)?;
                            let _first = self.conn.read_u16(self.idle_timeout, &mut self.budget)?;
                            let count = self.conn.read_u16(self.idle_timeout, &mut self.budget)?;
                            if count > 256 {
                                return Err(Error::Protocol("SetColourMapEntries too large"));
                            }
                            self.budget = Budget::new(HEADER_BUDGET);
                            self.msg = MsgState::ColourMap {
                                bytes_left: u64::from(count) * 6,
                            };
                        }
                        2 => return Ok(Some(Event::Bell)),
                        3 => {
                            // ServerCutText: pad(3) + length.
                            let mut pad = [0u8; 3];
                            self.conn
                                .read_into(&mut pad, self.idle_timeout, &mut self.budget)?;
                            let len = self.conn.read_u32(self.idle_timeout, &mut self.budget)?;
                            if len > MAX_CLIPBOARD {
                                return Err(Error::LimitExceeded("clipboard text too long"));
                            }
                            self.budget = Budget::new(u64::from(MAX_CLIPBOARD) + 16);
                            self.msg = MsgState::CutText { len };
                        }
                        _ => {
                            return Err(Error::Protocol("unknown server message type"));
                        }
                    }
                }
                MsgState::Update { rects_left } => {
                    if rects_left == 0 {
                        self.awaiting_update = false;
                        self.awaiting_full = false;
                        self.msg = MsgState::Idle;
                        self.budget = Budget::new(HEADER_BUDGET);
                        continue;
                    }
                    self.conn
                        .ensure_exact(12, self.idle_timeout, &mut self.budget)?;
                    let hdr_bytes: [u8; 12] = self
                        .conn
                        .view(12)
                        .try_into()
                        .map_err(|_| Error::Protocol("internal: short rect header"))?;
                    self.conn.advance(12);
                    let header = RectHeader {
                        x: u16::from_be_bytes([hdr_bytes[0], hdr_bytes[1]]),
                        y: u16::from_be_bytes([hdr_bytes[2], hdr_bytes[3]]),
                        w: u16::from_be_bytes([hdr_bytes[4], hdr_bytes[5]]),
                        h: u16::from_be_bytes([hdr_bytes[6], hdr_bytes[7]]),
                        encoding: i32::from_be_bytes([
                            hdr_bytes[8],
                            hdr_bytes[9],
                            hdr_bytes[10],
                            hdr_bytes[11],
                        ]),
                    };

                    let outcome = {
                        let Session {
                            conn,
                            pf,
                            fb,
                            zrle,
                            tight,
                            budget,
                            max_pixels,
                            idle_timeout,
                            scratch,
                            ..
                        } = self;
                        let mut dec = Dec {
                            conn,
                            pf,
                            fb,
                            zrle,
                            tight,
                            budget,
                            max_pixels: *max_pixels,
                            wait: *idle_timeout,
                            scratch,
                        };
                        decoders::decode_rect(&mut dec, header)?
                    };

                    match outcome {
                        Outcome::Frame(rect) => {
                            self.finish_rect(rects_left);
                            return Ok(Some(Event::Frame(Rect {
                                x: rect.x,
                                y: rect.y,
                                width: rect.w,
                                height: rect.h,
                            })));
                        }
                        Outcome::DesktopSize { width, height } => {
                            // DesktopSize is the last rectangle of an update.
                            self.awaiting_update = false;
                            self.awaiting_full = false;
                            self.msg = MsgState::Idle;
                            self.budget = Budget::new(HEADER_BUDGET);
                            return Ok(Some(Event::DesktopSize { width, height }));
                        }
                        Outcome::Cursor {
                            x,
                            y,
                            width,
                            height,
                            rgba,
                        } => {
                            self.finish_rect(rects_left);
                            return Ok(Some(Event::Cursor {
                                x,
                                y,
                                width,
                                height,
                                rgba,
                            }));
                        }
                        Outcome::LastRect => {
                            self.awaiting_update = false;
                            self.awaiting_full = false;
                            self.msg = MsgState::Idle;
                            self.budget = Budget::new(HEADER_BUDGET);
                            continue;
                        }
                        Outcome::Silent => {
                            self.finish_rect(rects_left);
                            continue;
                        }
                    }
                }
                MsgState::ColourMap { bytes_left } => {
                    let mut chunk = [0u8; 256];
                    let take = bytes_left.min(chunk.len() as u64) as usize;
                    self.conn
                        .read_into(&mut chunk[..take], self.idle_timeout, &mut self.budget)?;
                    let left = bytes_left - take as u64;
                    if left == 0 {
                        self.msg = MsgState::Idle;
                        continue;
                    }
                    self.msg = MsgState::ColourMap { bytes_left: left };
                }
                MsgState::CutText { len } => {
                    let mut bytes = vec![0u8; len as usize];
                    self.conn
                        .read_into(&mut bytes, self.idle_timeout, &mut self.budget)?;
                    self.msg = MsgState::Idle;
                    self.budget = Budget::new(HEADER_BUDGET);
                    let text = decode_cut_text(&bytes);
                    return Ok(Some(Event::ClipboardText(text)));
                }
            }
        }
    }

    /// Bookkeeping after one rectangle was handled.
    fn finish_rect(&mut self, rects_left: u16) {
        let left = rects_left.saturating_sub(1);
        if left == 0 {
            self.awaiting_update = false;
            self.awaiting_full = false;
            self.msg = MsgState::Idle;
            self.budget = Budget::new(HEADER_BUDGET);
        } else {
            self.msg = MsgState::Update { rects_left: left };
        }
    }

    /// True while a requested update has not been fully consumed yet
    /// (more rectangles of the current FramebufferUpdate are expected).
    /// Callers pacing requests should send the next request only when
    /// this is false, otherwise duplicate requests pile up on the server
    /// and its encoder backlog grows (observed multi-second lag against
    /// macOS Screen Sharing when requesting after every rectangle).
    pub fn awaiting_update(&self) -> bool {
        self.awaiting_update
    }

    /// Request a framebuffer update (best effort; errors ignored because
    /// the connection may already be dying).
    pub fn request_update(&mut self, incremental: bool, x: u16, y: u16, w: u16, h: u16) {
        let msg = update_request_message(incremental, x, y, w, h);
        if self.conn.write_all(&msg).is_ok() {
            self.awaiting_update = true;
            // Only full requests arm the idle timer (see `awaiting_full`),
            // and an incremental request must not disarm a full request
            // that is still outstanding.
            if !incremental {
                self.awaiting_full = true;
            }
        }
    }

    /// Send a key press or release (X11 keysym).
    pub fn send_keysym(&mut self, keysym: u32, down: bool) {
        let mut msg = [0u8; 8];
        msg[0] = 4; // KeyEvent
        msg[1] = u8::from(down);
        msg[4..8].copy_from_slice(&keysym.to_be_bytes());
        if self.conn.write_all(&msg).is_ok() {
            if down {
                if !self.pressed_keys.contains(&keysym) {
                    self.pressed_keys.push(keysym);
                }
            } else {
                self.pressed_keys.retain(|&k| k != keysym);
            }
        }
    }

    /// Send a pointer event (button bitmask: 1 left, 2 middle, 4 right).
    pub fn send_pointer(&mut self, x: u16, y: u16, buttons: u8) {
        // RFC 6143 §7.5.5 PointerEvent: type(1), button-mask(1), x(2), y(2).
        // No padding byte: a 7-byte message desyncs the server's input stream.
        let msg = [
            5,
            buttons,
            (x >> 8) as u8,
            (x & 0xFF) as u8,
            (y >> 8) as u8,
            (y & 0xFF) as u8,
        ];
        if self.conn.write_all(&msg).is_ok() {
            self.pointer_buttons = buttons;
            self.pointer_pos = (x, y);
        }
    }

    /// Send the clipboard to the server (ClientCutText). The payload is
    /// UTF-8: modern servers (macOS Screen Sharing, x11vnc-class) treat
    /// clipboard bytes as UTF-8, and sending Latin-1 destroyed every
    /// character above U+00FF (Japanese text became '?'). Silently
    /// capped at MAX_CLIPBOARD bytes on a char boundary.
    pub fn send_clipboard(&mut self, text: &str) {
        let bytes = encode_cut_text(text);
        let mut msg = Vec::with_capacity(8 + bytes.len());
        msg.push(6); // ClientCutText
        msg.extend_from_slice(&[0, 0, 0]);
        msg.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
        msg.extend_from_slice(&bytes);
        let _ = self.conn.write_all(&msg);
    }

    /// Release every tracked key and pointer button (best effort).
    pub fn release_all_inputs(&mut self) {
        let keys = std::mem::take(&mut self.pressed_keys);
        for keysym in keys {
            self.send_keysym(keysym, false);
        }
        if self.pointer_buttons != 0 {
            let (x, y) = self.pointer_pos;
            self.send_pointer(x, y, 0);
        }
    }
}

impl std::fmt::Debug for Session {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Session")
            .field("size", &self.framebuffer_size())
            .field("name", &self.name)
            .field("awaiting_update", &self.awaiting_update)
            .finish_non_exhaustive()
    }
}

fn set_pixel_format_message(pf: &PixelFormat) -> [u8; 20] {
    let mut msg = [0u8; 20];
    msg[0] = 0; // SetPixelFormat
    msg[4] = pf.bits_per_pixel;
    msg[5] = pf.depth;
    msg[6] = u8::from(pf.big_endian);
    msg[7] = u8::from(pf.true_colour);
    msg[8..10].copy_from_slice(&pf.red_max.to_be_bytes());
    msg[10..12].copy_from_slice(&pf.green_max.to_be_bytes());
    msg[12..14].copy_from_slice(&pf.blue_max.to_be_bytes());
    msg[14] = pf.red_shift;
    msg[15] = pf.green_shift;
    msg[16] = pf.blue_shift;
    msg
}

fn update_request_message(incremental: bool, x: u16, y: u16, w: u16, h: u16) -> [u8; 10] {
    // FramebufferUpdateRequest: [3, incremental, x(2), y(2), w(2), h(2)]
    // (no padding — RFC 6143 §7.5.3).
    let mut msg = [0u8; 10];
    msg[0] = 3;
    msg[1] = u8::from(incremental);
    msg[2..4].copy_from_slice(&x.to_be_bytes());
    msg[4..6].copy_from_slice(&y.to_be_bytes());
    msg[6..8].copy_from_slice(&w.to_be_bytes());
    msg[8..10].copy_from_slice(&h.to_be_bytes());
    msg
}

/// Decode a ServerCutText payload. The RFB spec says ISO 8859-1, but
/// every modern server (macOS Screen Sharing, x11vnc) actually sends
/// UTF-8 — mapping UTF-8 bytes 1:1 through Latin-1 mojibakes all
/// non-ASCII text. Prefer UTF-8 when the payload is valid UTF-8;
/// fall back to 1:1 Latin-1 mapping for genuine Latin-1 servers
/// (e.g. a lone 0xE9 byte is invalid UTF-8 and becomes 'é').
///
/// x11vnc additionally encodes every character above Latin-1 as a
/// literal `＼uXXXX` ASCII escape in ServerCutText (its clipboard
/// conversion to the spec's Latin-1 wire format), so Japanese arrives
/// as e.g. `\u30ea\u30af\u30a8\u30b9\u30c8`. Those escapes are undone
/// by `unescape_unicode_escapes` so the local clipboard gets the real
/// text. (Trade-off: genuine text that literally contains `\uXXXX`
/// sequences is also unescaped — in practice that pattern on the wire
/// overwhelmingly comes from the x11vnc conversion.)
fn decode_cut_text(bytes: &[u8]) -> String {
    let decoded = match std::str::from_utf8(bytes) {
        Ok(s) => s.to_string(),
        Err(_) => bytes.iter().map(|&b| char::from(b)).collect(),
    };
    unescape_unicode_escapes(&decoded)
}

/// Undo `\uXXXX` escapes (the form x11vnc emits for characters above
/// Latin-1), including UTF-16 surrogate pairs (`\uD83D\uDE00`).
/// Sequences that are not exactly four hex digits, lone surrogates,
/// and a trailing lone backslash are left untouched. Text without
/// any valid escape is returned unchanged (zero-allocation fast
/// path is not taken — the scan is linear and clipboard payloads
/// are small).
fn unescape_unicode_escapes(text: &str) -> String {
    if !text.as_bytes().contains(&b'\\') {
        return text.to_string();
    }
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    let mut changed = false;
    // Parse `\uXXXX` starting at `pos` (bytes[pos] == '\\').
    fn parse_escape(bytes: &[u8], pos: usize) -> Option<u32> {
        if bytes.get(pos + 1) != Some(&b'u') {
            return None;
        }
        let digits = bytes.get(pos + 2..pos + 6)?;
        let hex = std::str::from_utf8(digits).ok()?;
        u32::from_str_radix(hex, 16).ok()
    }
    while i < bytes.len() {
        if bytes[i] == b'\\' {
            if let Some(cp) = parse_escape(bytes, i) {
                if (0xd800..0xdc00).contains(&cp) {
                    // High surrogate: try to pair with a following
                    // `\uDC00..\uDFFF` escape.
                    if let Some(lo) = parse_escape(bytes, i + 6) {
                        if (0xdc00..0xe000).contains(&lo) {
                            let c = 0x10000 + ((cp - 0xd800) << 10) + (lo - 0xdc00);
                            if let Some(ch) = char::from_u32(c) {
                                out.push(ch);
                                i += 12;
                                changed = true;
                                continue;
                            }
                        }
                    }
                    // Lone surrogate: keep the escape literally.
                } else if let Some(ch) = char::from_u32(cp) {
                    out.push(ch);
                    i += 6;
                    changed = true;
                    continue;
                }
            }
        }
        // Not a (valid) escape: copy one char verbatim. `i` is always
        // on a char boundary here (escapes are ASCII, and we advance
        // by whole chars), so slicing is safe.
        let ch_len = text[i..].chars().next().map_or(1, |c| c.len_utf8());
        out.push_str(&text[i..i + ch_len]);
        i += ch_len;
    }
    if changed {
        out
    } else {
        text.to_string()
    }
}

/// Encode text for ClientCutText: UTF-8 bytes, capped at
/// MAX_CLIPBOARD bytes (never splitting a multi-byte char).
fn encode_cut_text(text: &str) -> Vec<u8> {
    let mut end = text.len().min(MAX_CLIPBOARD as usize);
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text.as_bytes()[..end].to_vec()
}

fn read_reason(conn: &mut Conn, wait: Duration, budget: &mut Budget) -> Result<String, Error> {
    let len = conn.read_u32(wait, budget)?;
    if len > MAX_REASON {
        return Err(Error::Protocol("reason string too long"));
    }
    let mut bytes = vec![0u8; len as usize];
    conn.read_into(&mut bytes, wait, budget)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}
