//! Rectangle decoders for the frame-buffer-update encodings.
//!
//! Supported: Raw (0), CopyRect (1), RRE (2), Hextile (5), Tight (7,
//! fill / basic-copy / palette / gradient / JPEG), ZRLE (16) and the
//! pseudo-encodings Cursor (-239), DesktopSize (-223), LastRect (-224)
//! and LEDState (-261). Tight JPEG rectangles are decoded with the
//! pure-Rust `jpeg-decoder` crate (they cannot be skipped without
//! desynchronising the stream, so decoding is the only option).
//!
//! Every decoder validates geometry against the current framebuffer, keeps
//! all size arithmetic in checked domain, and charges every received or
//! decompressed byte to the per-update [`Budget`]. Malformed input leads to
//! `Err`, never to a panic.

use crate::conn::{Budget, Conn};
use crate::error::Error;
use crate::fb::Framebuffer;
use crate::pixel::PixelFormat;
use crate::zlibx::ZStream;

pub(crate) const ENC_RAW: i32 = 0;
pub(crate) const ENC_COPYRECT: i32 = 1;
pub(crate) const ENC_RRE: i32 = 2;
pub(crate) const ENC_HEXTILE: i32 = 5;
pub(crate) const ENC_TIGHT: i32 = 7;
pub(crate) const ENC_ZRLE: i32 = 16;
pub(crate) const ENC_CURSOR: i32 = -239;
pub(crate) const ENC_DESKTOP_SIZE: i32 = -223;
pub(crate) const ENC_LAST_RECT: i32 = -224;
pub(crate) const ENC_LED_STATE: i32 = -261;

/// Hextile subencoding bits.
const HEX_RAW: u8 = 1;
const HEX_BG: u8 = 2;
const HEX_FG: u8 = 4;
const HEX_SUBRECTS: u8 = 8;
const HEX_COLORED: u8 = 16;

/// Tight subencoding values live in the high nibble of the control byte.
const TIGHT_FILL: u8 = 8;
const TIGHT_JPEG: u8 = 9;
const TIGHT_MAX: u8 = 13;
const TIGHT_FILTER_FLAG: u8 = 4;
/// Small payloads travel uncompressed below this size (TightVNC rule).
const TIGHT_MIN_TO_COMPRESS: usize = 12;

#[derive(Clone, Copy, Debug)]
pub(crate) struct RectHeader {
    pub x: u16,
    pub y: u16,
    pub w: u16,
    pub h: u16,
    pub encoding: i32,
}

/// What decoding one rectangle produced.
pub(crate) enum Outcome {
    /// Pixel rectangle landed in the framebuffer.
    Frame(RectHeader),
    /// Framebuffer was resized to the given dimensions.
    DesktopSize { width: u32, height: u32 },
    /// Cursor shape update (hotspot at x/y, RGBA pixels with alpha mask
    /// already applied).
    Cursor {
        x: u16,
        y: u16,
        width: u16,
        height: u16,
        rgba: Vec<u8>,
    },
    /// last-rect pseudo-encoding: the update ends here.
    LastRect,
    /// Pseudo-encoding that carries no event (LEDState).
    Silent,
}

/// Reusable staging buffers owned by the [`crate::session::Session`] and
/// borrowed by every rectangle decode.
///
/// Moving them out of the per-rect [`Dec`] eliminates the per-rectangle
/// (and per-tile) `Vec` allocations of the decode hot path: after the
/// first rectangle of a given size has grown a buffer, decoding the same
/// shapes allocates nothing (verified by `tests/alloc.rs` with a counting
/// global allocator).
#[derive(Default)]
pub(crate) struct Scratch {
    /// Per-row pixel conversion buffer (RGBA, one framebuffer row).
    pub row: Vec<u8>,
    /// CopyRect staging (overlapping source/destination copies).
    pub copy_scratch: Vec<u8>,
    /// Wire-format pixel staging: Raw rectangle payload, Hextile raw tile,
    /// Tight rect data / palette TPIXELs, Tight JPEG input, cursor pixels.
    pub payload: Vec<u8>,
    /// RGBA staging: Tight palette entries, Tight JPEG output, cursor
    /// pixels after alpha application, ZRLE decoded palette entries.
    pub rgba_out: Vec<u8>,
    /// ZRLE tile buffer (RGBA, up to 64×64×4 bytes).
    pub zrle_tile: Vec<u8>,
    /// ZRLE CPIXEL staging (palette entries and raw-tile pixels).
    pub zrle_raw: Vec<u8>,
    /// Tight gradient filter rows: previous + current RGB row + output
    /// RGBA row (`w * 3 * 2 + w * 4` bytes).
    pub grad_rows: Vec<u8>,
    /// Misc small staging (cursor alpha mask).
    pub misc: Vec<u8>,
}

/// Grow `buf` to at least `n` bytes (zero-filling new capacity). Callers
/// fully initialise whatever they hand to the wire or a converter, so the
/// zero fill only runs while a buffer grows — never in steady state.
fn ensure(buf: &mut Vec<u8>, n: usize) {
    if buf.len() < n {
        buf.resize(n, 0);
    }
}

/// Everything a decoder needs, bundled to keep signatures readable.
///
/// All buffers are borrowed from the session ([`Scratch`]) so that
/// decoding a stream of rectangles performs no heap allocations after
/// warm-up.
pub(crate) struct Dec<'a> {
    pub conn: &'a mut Conn,
    pub pf: &'a PixelFormat,
    pub fb: &'a mut Framebuffer,
    pub zrle: &'a mut ZStream,
    pub tight: &'a mut [ZStream; 4],
    pub budget: &'a mut Budget,
    pub max_pixels: u32,
    /// Wait used for all mid-message reads (idle bound).
    pub wait: std::time::Duration,
    /// All reusable staging buffers.
    pub scratch: &'a mut Scratch,
}

fn rect_pixels(w: u16, h: u16) -> Result<u64, Error> {
    u64::from(w)
        .checked_mul(u64::from(h))
        .ok_or(Error::Protocol("rectangle size overflow"))
}

/// Verify that the rectangle lies inside the current framebuffer.
fn check_in_screen(fb: &Framebuffer, r: &RectHeader) -> Result<(), Error> {
    let xr = u32::from(r.x) + u32::from(r.w);
    let yr = u32::from(r.y) + u32::from(r.h);
    if xr > fb.width() || yr > fb.height() {
        return Err(Error::Protocol("update rectangle outside framebuffer"));
    }
    Ok(())
}

pub(crate) fn decode_rect(d: &mut Dec, r: RectHeader) -> Result<Outcome, Error> {
    // Pseudo-encodings are checked first; DesktopSize supplies a *new*
    // framebuffer size instead of being bounded by the current one.
    match r.encoding {
        ENC_LAST_RECT => return Ok(Outcome::LastRect),
        ENC_DESKTOP_SIZE => {
            let width = u32::from(r.w);
            let height = u32::from(r.h);
            d.fb.resize_keep(width, height, d.max_pixels)?;
            return Ok(Outcome::DesktopSize { width, height });
        }
        ENC_CURSOR => return decode_cursor(d, r),
        ENC_LED_STATE => {
            let mut buf = [0u8; 2];
            d.conn.read_into(&mut buf, d.wait, d.budget)?;
            return Ok(Outcome::Silent);
        }
        ENC_RAW | ENC_COPYRECT | ENC_RRE | ENC_HEXTILE | ENC_TIGHT | ENC_ZRLE => {}
        _ => {
            return Err(Error::Protocol("unknown or unsupported encoding"));
        }
    }
    check_in_screen(d.fb, &r)?;
    let outcome = match r.encoding {
        ENC_RAW => decode_raw(d, r)?,
        ENC_COPYRECT => decode_copyrect(d, r)?,
        ENC_RRE => decode_rre(d, r)?,
        ENC_HEXTILE => decode_hextile(d, r)?,
        ENC_TIGHT => decode_tight(d, r)?,
        ENC_ZRLE => decode_zrle(d, r)?,
        _ => Outcome::Silent,
    };
    Ok(outcome)
}

fn frame(r: RectHeader) -> Outcome {
    Outcome::Frame(r)
}

/// Convert a raw pixel array and blit it. Shared by Raw / Hextile-raw /
/// Tight-copy paths that hand over whole-pixel or RGB-triplet rows.
///
/// Takes the session pieces as *disjoint field borrows* (not the whole
/// `Dec`) so callers can keep `src` pointing into a borrowed staging
/// buffer at the same time.
#[allow(clippy::too_many_arguments)] // rect geometry + borrowed session pieces
fn blit_pixels(
    x: u32,
    y: u32,
    w: u32,
    h: u32,
    src: &[u8],
    src_pixel_len: usize,
    pf: &PixelFormat,
    fb: &mut Framebuffer,
    row: &mut Vec<u8>,
) -> Result<(), Error> {
    if src_pixel_len == 0 {
        return Err(Error::Protocol("internal: zero-size pixel"));
    }
    // Only one row is converted at a time: the shared row buffer needs
    // `w * 4` bytes, not the whole rectangle's worth.
    if row.len() < w as usize * 4 {
        row.resize(w as usize * 4, 0);
    }
    for row_i in 0..h as usize {
        let at = row_i * w as usize * src_pixel_len;
        let src_row = src
            .get(at..at + w as usize * src_pixel_len)
            .ok_or(Error::Protocol("pixel data truncated"))?;
        match (src_pixel_len, pf.tight_is_888()) {
            (3, true) => pf.tight_rgb_to_rgba(src_row, w as usize, row)?,
            (3, false) => {
                return Err(Error::Protocol(
                    "internal: 3-byte pixels without 888 format",
                ))
            }
            _ => pf.pixels_to_rgba(src_row, w as usize, row)?,
        }
        fb.blit(x, y + row_i as u32, w, 1, row)?;
    }
    Ok(())
}

fn decode_raw(d: &mut Dec, r: RectHeader) -> Result<Outcome, Error> {
    let pixels = rect_pixels(r.w, r.h)?;
    let bytes = pixels * d.pf.bytes_per_pixel() as u64;
    if bytes > d.budget.remaining() {
        return Err(Error::LimitExceeded("update data exceeds per-update limit"));
    }
    if r.w == 0 || r.h == 0 {
        return Ok(frame(r));
    }
    // Bulk payload: straight from the socket into the reusable staging
    // buffer — no per-rect Vec, no extra rbuf copy (bytes == 0 was already
    // handled above, so this never allocates for empty rects).
    ensure(&mut d.scratch.payload, bytes as usize);
    let buf = &mut d.scratch.payload[..bytes as usize];
    d.conn.read_into_direct(buf, d.budget)?;
    blit_pixels(
        u32::from(r.x),
        u32::from(r.y),
        u32::from(r.w),
        u32::from(r.h),
        buf,
        d.pf.bytes_per_pixel(),
        d.pf,
        d.fb,
        &mut d.scratch.row,
    )?;
    Ok(frame(r))
}

fn decode_copyrect(d: &mut Dec, r: RectHeader) -> Result<Outcome, Error> {
    let sx = d.conn.read_u16(d.wait, d.budget)?;
    let sy = d.conn.read_u16(d.wait, d.budget)?;
    // Source region must be inside the framebuffer as well.
    let sxr = u32::from(sx) + u32::from(r.w);
    let syr = u32::from(sy) + u32::from(r.h);
    if sxr > d.fb.width() || syr > d.fb.height() {
        return Err(Error::Protocol("CopyRect source outside framebuffer"));
    }
    if r.w == 0 || r.h == 0 {
        return Ok(frame(r));
    }
    d.fb.copy_rect(
        u32::from(sx),
        u32::from(sy),
        u32::from(r.x),
        u32::from(r.y),
        u32::from(r.w),
        u32::from(r.h),
        &mut d.scratch.copy_scratch,
    )?;
    Ok(frame(r))
}

fn decode_rre(d: &mut Dec, r: RectHeader) -> Result<Outcome, Error> {
    let nsub = d.conn.read_u32(d.wait, d.budget)?;
    let bpp = d.pf.bytes_per_pixel();
    let mut pixbuf = [0u8; 4];
    let mut bg = [0u8; 4];
    // Background colour first.
    if bpp > 4 {
        return Err(Error::Protocol("internal: bad bytes-per-pixel"));
    }
    // Bound the total fill *work*: subrectangles may overlap arbitrarily,
    // so `nsub` alone is not a safe bound — a hostile stream of tiny
    // full-rect subrectangles would otherwise keep the client busy for
    // days while consuming only a handful of budget bytes. Legitimate
    // encoders partition the rectangle (total fill ≈ rect area), so 64x
    // the rectangle area plus a small constant is far beyond anything a
    // real encoder produces.
    let fill_limit = u64::from(r.w)
        .saturating_mul(u64::from(r.h))
        .saturating_mul(64)
        .saturating_add(4096);
    let mut fill_used: u64 = 0;
    let mut tmp = [0u8; 4];
    d.conn.read_into(&mut tmp[..bpp], d.wait, d.budget)?;
    d.pf.pixels_to_rgba(&tmp[..bpp], 1, &mut bg)?;
    d.fb.fill(
        u32::from(r.x),
        u32::from(r.y),
        u32::from(r.w),
        u32::from(r.h),
        bg,
    );
    for _ in 0..nsub {
        d.conn.read_into(&mut tmp[..bpp], d.wait, d.budget)?;
        d.pf.pixels_to_rgba(&tmp[..bpp], 1, &mut pixbuf)?;
        let sx = d.conn.read_u16(d.wait, d.budget)?;
        let sy = d.conn.read_u16(d.wait, d.budget)?;
        let sw = d.conn.read_u16(d.wait, d.budget)?;
        let sh = d.conn.read_u16(d.wait, d.budget)?;
        if u32::from(sx) + u32::from(sw) > u32::from(r.w)
            || u32::from(sy) + u32::from(sh) > u32::from(r.h)
        {
            return Err(Error::Protocol("RRE subrectangle outside rect"));
        }
        fill_used = fill_used.saturating_add(u64::from(sw) * u64::from(sh));
        if fill_used > fill_limit {
            return Err(Error::Protocol("RRE subrectangle flood"));
        }
        d.fb.fill(
            u32::from(r.x) + u32::from(sx),
            u32::from(r.y) + u32::from(sy),
            u32::from(sw),
            u32::from(sh),
            pixbuf,
        );
    }
    Ok(frame(r))
}

fn decode_hextile(d: &mut Dec, r: RectHeader) -> Result<Outcome, Error> {
    let bpp = d.pf.bytes_per_pixel();
    if bpp == 0 || bpp > 4 {
        return Err(Error::Protocol("internal: bad bytes-per-pixel"));
    }
    let mut bg: Option<[u8; 4]> = None;
    let mut fg: Option<[u8; 4]> = None;
    let mut pixbuf = [0u8; 4];
    let mut tmp = [0u8; 4];

    let mut ty = u32::from(r.y);
    while ty < u32::from(r.y) + u32::from(r.h) {
        let th = 16u32.min(u32::from(r.y) + u32::from(r.h) - ty);
        let mut tx = u32::from(r.x);
        while tx < u32::from(r.x) + u32::from(r.w) {
            let tw = 16u32.min(u32::from(r.x) + u32::from(r.w) - tx);
            let sub = d.conn.read_u8(d.wait, d.budget)?;
            if sub & !(HEX_RAW | HEX_BG | HEX_FG | HEX_SUBRECTS | HEX_COLORED) != 0 {
                return Err(Error::Protocol("unknown hextile subencoding bits"));
            }
            if sub & HEX_RAW != 0 {
                let pixels = rect_pixels(tw as u16, th as u16)?;
                let bytes = pixels * bpp as u64;
                if bytes > d.budget.remaining() {
                    return Err(Error::LimitExceeded("update data exceeds per-update limit"));
                }
                // Reusable staging: at most one 16×16 tile per read; the
                // buffer persists across tiles and rects.
                ensure(&mut d.scratch.payload, bytes as usize);
                let buf = &mut d.scratch.payload[..bytes as usize];
                d.conn.read_into_direct(buf, d.budget)?;
                blit_pixels(tx, ty, tw, th, buf, bpp, d.pf, d.fb, &mut d.scratch.row)?;
                // Background/foreground may not be carried over raw tiles.
                bg = None;
                fg = None;
            } else {
                if sub & HEX_BG != 0 {
                    d.conn.read_into(&mut tmp[..bpp], d.wait, d.budget)?;
                    d.pf.pixels_to_rgba(&tmp[..bpp], 1, &mut pixbuf)?;
                    bg = Some(pixbuf);
                }
                let bgc = bg.ok_or(Error::Protocol("hextile background missing"))?;
                d.fb.fill(tx, ty, tw, th, bgc);
                if sub & HEX_FG != 0 {
                    d.conn.read_into(&mut tmp[..bpp], d.wait, d.budget)?;
                    d.pf.pixels_to_rgba(&tmp[..bpp], 1, &mut pixbuf)?;
                    fg = Some(pixbuf);
                }
                if sub & HEX_SUBRECTS != 0 {
                    let count = d.conn.read_u8(d.wait, d.budget)?;
                    for _ in 0..count {
                        let color = if sub & HEX_COLORED != 0 {
                            d.conn.read_into(&mut tmp[..bpp], d.wait, d.budget)?;
                            d.pf.pixels_to_rgba(&tmp[..bpp], 1, &mut pixbuf)?;
                            pixbuf
                        } else {
                            fg.ok_or(Error::Protocol("hextile foreground missing"))?
                        };
                        let xy = d.conn.read_u8(d.wait, d.budget)?;
                        let wh = d.conn.read_u8(d.wait, d.budget)?;
                        let sx = u32::from(xy >> 4);
                        let sy = u32::from(xy & 0x0F);
                        let sw = u32::from(wh >> 4) + 1;
                        let sh = u32::from(wh & 0x0F) + 1;
                        if sx >= tw || sy >= th || sw > tw - sx || sh > th - sy {
                            return Err(Error::Protocol("hextile subrectangle outside tile"));
                        }
                        d.fb.fill(tx + sx, ty + sy, sw, sh, color);
                    }
                }
                // RFC 6143 §7.7.4: the foreground may not be carried over
                // if the previous tile had the SubrectsColored bit set.
                if sub & HEX_COLORED != 0 {
                    fg = None;
                }
            }
            tx += tw;
        }
        ty += th;
    }
    Ok(frame(r))
}

// ---------------------------------------------------------------------------
// ZRLE
// ---------------------------------------------------------------------------

/// Read exactly `out.len()` decompressed bytes for one rectangle.
/// Takes disjoint field borrows so callers can pass `&mut d.conn`,
/// `&mut d.zrle` and `&mut d.budget` simultaneously.
#[allow(clippy::too_many_arguments)]
fn zr_read(
    conn: &mut Conn,
    zs: &mut ZStream,
    budget: &mut Budget,
    wait: std::time::Duration,
    out: &mut [u8],
    in_left: &mut u64,
    what: &'static str,
) -> Result<(), Error> {
    zs.inflate_exact(conn, out, in_left, wait, budget, what)
}

fn decode_zrle(d: &mut Dec, r: RectHeader) -> Result<Outcome, Error> {
    let len = d.conn.read_u32(d.wait, d.budget)?;
    if len == 0 && r.w != 0 && r.h != 0 {
        return Err(Error::Protocol("ZRLE rectangle with empty data"));
    }
    if u64::from(len) > d.budget.remaining() {
        return Err(Error::LimitExceeded("update data exceeds per-update limit"));
    }
    let mut in_left = u64::from(len);
    d.zrle.begin();
    let cp = d.pf.cpixel_len();
    // Reusable tile scratch: sized once for the whole rectangle (max
    // 64×64 tile), then borrowed for its duration — no per-tile or
    // per-rect allocations. The decoded palette (≤127 RGBA entries) shares
    // the RGBA staging buffer; nothing else uses it inside ZRLE.
    ensure(&mut d.scratch.zrle_tile, 64 * 64 * 4);
    ensure(&mut d.scratch.zrle_raw, 64 * 64 * cp);
    ensure(&mut d.scratch.rgba_out, 128 * 4);
    let tile: &mut [u8] = &mut d.scratch.zrle_tile;
    let raw: &mut [u8] = &mut d.scratch.zrle_raw;
    let palette_src: &mut [u8] = &mut d.scratch.rgba_out;
    let mut packed = [0u8; 64 * 8]; // one packed row of a 64-wide tile

    let mut ty = u32::from(r.y);
    while ty < u32::from(r.y) + u32::from(r.h) {
        let th = 64u32.min(u32::from(r.y) + u32::from(r.h) - ty);
        let mut tx = u32::from(r.x);
        while tx < u32::from(r.x) + u32::from(r.w) {
            let tw = 64u32.min(u32::from(r.x) + u32::from(r.w) - tx);
            let tile_px = (tw * th) as usize;

            let mode = {
                let mut m = [0u8; 1];
                zr_read(
                    d.conn,
                    d.zrle,
                    d.budget,
                    d.wait,
                    &mut m,
                    &mut in_left,
                    "ZRLE tile data truncated",
                )?;
                m[0]
            };
            let rle = mode & 0x80 != 0;
            let pal_size = (mode & 0x7F) as usize;

            // Palette entries arrive as CPIXELs.
            if pal_size > 0 {
                let need = pal_size * cp;
                zr_read(
                    d.conn,
                    d.zrle,
                    d.budget,
                    d.wait,
                    &mut raw[..need],
                    &mut in_left,
                    "ZRLE tile data truncated",
                )?;
                d.pf.cpixels_to_rgba(&raw[..need], pal_size, &mut palette_src[..pal_size * 4])?;
            }

            if pal_size == 1 {
                // Solid tile.
                let mut color = [0u8; 4];
                color.copy_from_slice(&palette_src[..4]);
                d.fb.fill(tx, ty, tw, th, color);
            } else if !rle {
                if pal_size == 0 {
                    // Raw tile.
                    let need = tile_px * cp;
                    zr_read(
                        d.conn,
                        d.zrle,
                        d.budget,
                        d.wait,
                        &mut raw[..need],
                        &mut in_left,
                        "ZRLE tile data truncated",
                    )?;
                    d.pf.cpixels_to_rgba(&raw[..need], tile_px, &mut tile[..tile_px * 4])?;
                    d.fb.blit(tx, ty, tw, th, &tile[..tile_px * 4])?;
                } else {
                    // Packed palette indices, rows byte-aligned, MSB first.
                    let bits: u32 = if pal_size > 16 {
                        8
                    } else if pal_size > 4 {
                        4
                    } else if pal_size > 2 {
                        2
                    } else {
                        1
                    };
                    let row_bytes = (tw as usize * bits as usize).div_ceil(8);
                    for row in 0..th as usize {
                        let pr = &mut packed[..row_bytes];
                        zr_read(
                            d.conn,
                            d.zrle,
                            d.budget,
                            d.wait,
                            pr,
                            &mut in_left,
                            "ZRLE tile data truncated",
                        )?;
                        let mask = (1u32 << bits) - 1;
                        for col in 0..tw as usize {
                            let bitpos = col * bits as usize;
                            let byte = pr
                                .get(bitpos / 8)
                                .copied()
                                .ok_or(Error::Protocol("ZRLE packed row too short"))?;
                            let shift = 8 - bits as usize - (bitpos % 8);
                            let index = ((byte >> shift) as u32 & mask) as usize & 0x7F;
                            if index >= pal_size {
                                return Err(Error::Protocol("ZRLE palette index out of range"));
                            }
                            let at = (row * tw as usize + col) * 4;
                            tile[at..at + 4]
                                .copy_from_slice(&palette_src[index * 4..index * 4 + 4]);
                        }
                    }
                    // F9 fix: blit the *whole* tile once after all rows are
                    // staged. The previous per-row blit read from tile
                    // offset 0 (`fb.blit(..., tw, 1, &tile)`), so every row
                    // of the tile rendered row 0's pixels.
                    d.fb.blit(tx, ty, tw, th, &tile[..tile_px * 4])?;
                }
            } else {
                // Run-length encoded tiles; runs may cross row boundaries.
                let mut pos = 0usize; // pixel offset within tile
                let mut cpbuf = [0u8; 4];
                if pal_size == 0 {
                    // Plain RLE: CPIXEL + length varint; the run length is
                    // one more than the sum of the length bytes, any byte
                    // other than 255 terminates (RFC 6143 §7.7.6).
                    while pos < tile_px {
                        zr_read(
                            d.conn,
                            d.zrle,
                            d.budget,
                            d.wait,
                            &mut cpbuf[..cp],
                            &mut in_left,
                            "ZRLE tile data truncated",
                        )?;
                        let pixel =
                            d.pf.read_cpixel(&cpbuf[..cp])
                                .ok_or(Error::Protocol("ZRLE cpixel truncated"))?;
                        let rgba = d.pf.pixel_to_rgba(pixel);
                        let mut run: u64 = 1;
                        loop {
                            let mut b = [0u8; 1];
                            zr_read(
                                d.conn,
                                d.zrle,
                                d.budget,
                                d.wait,
                                &mut b,
                                &mut in_left,
                                "ZRLE tile data truncated",
                            )?;
                            run = run.saturating_add(u64::from(b[0]));
                            if b[0] != 255 {
                                break;
                            }
                            if run > tile_px as u64 {
                                return Err(Error::Protocol("ZRLE run length overflow"));
                            }
                        }
                        if run > (tile_px - pos) as u64 {
                            return Err(Error::Protocol("ZRLE run length overflow"));
                        }
                        for _ in 0..run {
                            let at = pos * 4;
                            tile[at..at + 4].copy_from_slice(&rgba);
                            pos += 1;
                        }
                    }
                } else {
                    // Palette RLE: index byte, top bit set = length follows.
                    while pos < tile_px {
                        let mut b = [0u8; 1];
                        zr_read(
                            d.conn,
                            d.zrle,
                            d.budget,
                            d.wait,
                            &mut b,
                            &mut in_left,
                            "ZRLE tile data truncated",
                        )?;
                        let index = (b[0] & 0x7F) as usize;
                        if index >= pal_size {
                            return Err(Error::Protocol("ZRLE palette index out of range"));
                        }
                        let mut run: u64 = 1;
                        if b[0] & 0x80 != 0 {
                            loop {
                                let mut lb = [0u8; 1];
                                zr_read(
                                    d.conn,
                                    d.zrle,
                                    d.budget,
                                    d.wait,
                                    &mut lb,
                                    &mut in_left,
                                    "ZRLE tile data truncated",
                                )?;
                                run = run.saturating_add(u64::from(lb[0]));
                                if lb[0] != 255 {
                                    break;
                                }
                                if run > tile_px as u64 {
                                    return Err(Error::Protocol("ZRLE run length overflow"));
                                }
                            }
                        }
                        if run > (tile_px - pos) as u64 {
                            return Err(Error::Protocol("ZRLE run length overflow"));
                        }
                        for _ in 0..run {
                            let at = pos * 4;
                            tile[at..at + 4]
                                .copy_from_slice(&palette_src[index * 4..index * 4 + 4]);
                            pos += 1;
                        }
                    }
                }
                d.fb.blit(tx, ty, tw, th, &tile[..tile_px * 4])?;
            }
            tx += tw;
        }
        ty += th;
    }

    // The zlib stream must stay aligned between rectangles: consume any
    // remaining compressed bytes of this rectangle.
    if in_left > 0 {
        d.zrle.drain(d.conn, &mut in_left, d.wait, d.budget)?;
    }
    Ok(frame(r))
}

// ---------------------------------------------------------------------------
// Tight
// ---------------------------------------------------------------------------

/// Compact (Tight-style) length varint. Takes the connection pieces as
/// disjoint borrows so callers may hold staging-buffer borrows at once.
fn read_compact_length(
    conn: &mut Conn,
    wait: std::time::Duration,
    budget: &mut Budget,
) -> Result<u32, Error> {
    let b0 = conn.read_u8(wait, budget)?;
    let mut result = u32::from(b0 & 0x7F);
    if b0 & 0x80 != 0 {
        let b1 = conn.read_u8(wait, budget)?;
        result |= u32::from(b1 & 0x7F) << 7;
        if b1 & 0x80 != 0 {
            let b2 = conn.read_u8(wait, budget)?;
            result |= u32::from(b2) << 14;
        }
    }
    Ok(result)
}

fn decode_tight(d: &mut Dec, r: RectHeader) -> Result<Outcome, Error> {
    let ctrl = d.conn.read_u8(d.wait, d.budget)?;
    let resets = ctrl & 0x0F;
    for (i, slot) in d.tight.iter_mut().enumerate().take(4) {
        if resets & (1 << i) != 0 {
            slot.reset();
        }
    }
    let subtype = ctrl >> 4;
    if subtype > TIGHT_MAX {
        return Err(Error::Protocol("bad Tight subencoding"));
    }
    if subtype == TIGHT_FILL {
        let n = d.pf.tight_pixel_len();
        let mut raw = [0u8; 4];
        d.conn.read_into(&mut raw[..n], d.wait, d.budget)?;
        let mut rgba = [0u8; 4];
        if d.pf.tight_is_888() {
            d.pf.tight_rgb_to_rgba(&raw[..n], 1, &mut rgba)?;
        } else {
            d.pf.pixels_to_rgba(&raw[..n], 1, &mut rgba)?;
        }
        d.fb.fill(
            u32::from(r.x),
            u32::from(r.y),
            u32::from(r.w),
            u32::from(r.h),
            rgba,
        );
        return Ok(frame(r));
    }
    if subtype == TIGHT_JPEG {
        return decode_tight_jpeg(d, r);
    }
    // Rects wider than the framebuffer are already rejected; zero-area
    // rects fall through the normal path (data_size becomes 0, loops are
    // empty) so the filter/palette framing bytes are still consumed.

    // Basic compression.
    let stream_id = (subtype & 0x03) as usize;
    let mut pal_size = 0usize;
    let mut gradient = false;
    // Decoded palette entries (RGBA); a shared borrow of the reusable RGBA
    // staging buffer, kept for the index pass below. Disjoint from the
    // `payload` buffer the (possibly compressed) index data uses.
    let mut pal_rgba: &[u8] = &[];
    if subtype & TIGHT_FILTER_FLAG != 0 {
        let filter = d.conn.read_u8(d.wait, d.budget)?;
        match filter {
            0 => {}
            1 => {
                pal_size = usize::from(d.conn.read_u8(d.wait, d.budget)?) + 1;
                // Palette entries live on the wire before the (possibly
                // compressed) index data. Staged through the reusable
                // buffers: TPIXELs in `payload`, RGBA in `rgba_out`.
                let entry = d.pf.tight_pixel_len();
                ensure(&mut d.scratch.payload, pal_size * entry);
                let praw = &mut d.scratch.payload[..pal_size * entry];
                d.conn.read_into(praw, d.wait, d.budget)?;
                ensure(&mut d.scratch.rgba_out, pal_size * 4);
                if entry == 3 && d.pf.tight_is_888() {
                    d.pf.tight_rgb_to_rgba(
                        praw,
                        pal_size,
                        &mut d.scratch.rgba_out[..pal_size * 4],
                    )?;
                } else {
                    d.pf.pixels_to_rgba(praw, pal_size, &mut d.scratch.rgba_out[..pal_size * 4])?;
                }
                pal_rgba = &d.scratch.rgba_out[..pal_size * 4];
            }
            2 => {
                if !d.pf.tight_is_888() {
                    return Err(Error::Unsupported("Tight gradient filter"));
                }
                gradient = true;
            }
            _ => return Err(Error::Protocol("bad Tight filter id")),
        }
    }

    let plen = d.pf.tight_pixel_len();
    let row_size: u64 = if pal_size > 0 {
        if pal_size <= 2 {
            u64::from(r.w).div_ceil(8)
        } else {
            u64::from(r.w)
        }
    } else {
        u64::from(r.w) * plen as u64
    };
    let data_size = row_size
        .checked_mul(u64::from(r.h))
        .ok_or(Error::Protocol("Tight rect size overflow"))?;
    if data_size > d.budget.remaining() {
        return Err(Error::LimitExceeded("update data exceeds per-update limit"));
    }

    // Rect data staged in the reusable payload buffer (bounded by the
    // budget check above). Inline (< 12 bytes) data skips the zlib layer.
    ensure(&mut d.scratch.payload, data_size as usize);
    let buf = &mut d.scratch.payload[..data_size as usize];
    if data_size < TIGHT_MIN_TO_COMPRESS as u64 {
        d.conn.read_into(buf, d.wait, d.budget)?;
    } else {
        let clen = read_compact_length(d.conn, d.wait, d.budget)?;
        if u64::from(clen) > d.budget.remaining() {
            return Err(Error::LimitExceeded("update data exceeds per-update limit"));
        }
        let mut in_left = u64::from(clen);
        let zs = &mut d.tight[stream_id];
        zs.begin();
        zs.inflate_exact(
            d.conn,
            buf,
            &mut in_left,
            d.wait,
            d.budget,
            "Tight rectangle data truncated",
        )?;
        if in_left > 0 {
            zs.drain(d.conn, &mut in_left, d.wait, d.budget)?;
        }
    }

    if pal_size > 0 {
        // Palette indices: 1 bit per pixel for <= 2 entries, 8 bits
        // otherwise, rows MSB-first (byte-aligned only in the 1-bit case).
        let w = u32::from(r.w);
        let h = u32::from(r.h);
        let one_bit = pal_size <= 2;
        let row_bytes = if one_bit {
            (w as usize).div_ceil(8)
        } else {
            w as usize
        };
        ensure(&mut d.scratch.row, w as usize * 4);
        for row in 0..h as usize {
            let src = buf
                .get(row * row_bytes..row * row_bytes + row_bytes)
                .ok_or(Error::Protocol("Tight index data truncated"))?;
            for col in 0..w as usize {
                let index = if one_bit {
                    let byte = src
                        .get(col / 8)
                        .copied()
                        .ok_or(Error::Protocol("Tight index data truncated"))?;
                    usize::from(byte & (0x80 >> (col % 8)) != 0)
                } else {
                    usize::from(
                        src.get(col)
                            .copied()
                            .ok_or(Error::Protocol("Tight index data truncated"))?,
                    )
                };
                if index >= pal_size {
                    return Err(Error::Protocol("Tight palette index out of range"));
                }
                let at = col * 4;
                d.scratch.row[at..at + 4].copy_from_slice(&pal_rgba[index * 4..index * 4 + 4]);
            }
            d.fb.blit(
                u32::from(r.x),
                u32::from(r.y) + row as u32,
                w,
                1,
                &d.scratch.row,
            )?;
        }
        Ok(frame(r))
    } else if gradient {
        decode_tight_gradient(d.fb, &mut d.scratch.grad_rows, &r, buf)?;
        Ok(frame(r))
    } else {
        // Basic copy: rows of Tight pixels.
        let w = u32::from(r.w);
        let h = u32::from(r.h);
        for row in 0..h {
            let src_at = row as usize * w as usize * plen;
            let src = buf
                .get(src_at..src_at + w as usize * plen)
                .ok_or(Error::Protocol("Tight pixel data truncated"))?;
            blit_pixels(
                u32::from(r.x),
                u32::from(r.y) + row,
                w,
                1,
                src,
                plen,
                d.pf,
                d.fb,
                &mut d.scratch.row,
            )?;
        }
        Ok(frame(r))
    }
}

/// Tight gradient filter (24-bit variant used for 888 formats), following
/// TigerVNC's FilterGradient24 reference algorithm.
///
/// Takes the framebuffer and the reusable row buffer directly (not the
/// whole `Dec`) so `buf` can stay borrowed from the session's payload
/// staging; the three row buffers are disjoint slices of `grad_rows`
/// (previous RGB row, current RGB row, output RGBA row).
fn decode_tight_gradient(
    fb: &mut Framebuffer,
    grad_rows: &mut Vec<u8>,
    r: &RectHeader,
    buf: &[u8],
) -> Result<(), Error> {
    let w = u32::from(r.w) as usize;
    let h = u32::from(r.h) as usize;
    if buf.len() < w * h * 3 {
        return Err(Error::Protocol("Tight gradient data truncated"));
    }
    let need = w * 3 * 2 + w * 4;
    if grad_rows.len() < need {
        grad_rows.resize(need, 0);
    }
    let g = &mut grad_rows[..need];
    let (prev_row, rest) = g.split_at_mut(w * 3);
    let (this_row, out_row) = rest.split_at_mut(w * 3);
    let mut est = [0i32; 3];
    let mut pix = [0u8; 3];
    for y in 0..h {
        for x in 0..w {
            if x == 0 {
                for c in 0..3 {
                    let v = u16::from(buf[y * w * 3 + c]).wrapping_add(u16::from(prev_row[c]));
                    pix[c] = v as u8;
                    this_row[c] = pix[c];
                }
            } else {
                for c in 0..3 {
                    let p = i32::from(prev_row[x * 3 + c]);
                    let cur = i32::from(pix[c]);
                    let prev = i32::from(prev_row[(x - 1) * 3 + c]);
                    est[c] = (p + cur - prev).clamp(0, 255);
                    let v = u16::from(buf[(y * w + x) * 3 + c]).wrapping_add(est[c] as u16);
                    pix[c] = v as u8;
                    this_row[x * 3 + c] = pix[c];
                }
            }
            out_row[x * 4] = pix[0];
            out_row[x * 4 + 1] = pix[1];
            out_row[x * 4 + 2] = pix[2];
            out_row[x * 4 + 3] = 255;
        }
        prev_row.copy_from_slice(this_row);
        fb.blit(
            u32::from(r.x),
            u32::from(r.y) + y as u32,
            u32::from(r.w),
            1,
            out_row,
        )?;
    }
    Ok(())
}

/// Tight JPEG rectangle (sub-encoding 9): a compact-length-prefixed,
/// self-contained JPEG stream. A JPEG rect can never be skipped without
/// desynchronising the stream, so it is decoded here (DEBUG_REPORT R3).
///
/// Hardening:
/// * The compressed size comes from the wire (compact length) and is charged
///   to the per-update budget before reading.
/// * `set_max_decoding_buffer_size` caps the decoder's output allocation at
///   the rectangle's area (rects are already validated against the
///   framebuffer, hence ≤ `max_pixels` px, worst case CMYK32 = 4 bytes/px).
///   The decoded output therefore needs no separate budget charge.
/// * After `decode()` returns `Ok`, jpeg-decoder has validated sample
///   precision (2..=16) and component count (1/3/4), so the subsequent
///   `info()` call is total and cannot panic; the output format is one of
///   L8/L16/RGB24/CMYK32 and the pixel count is re-checked below.
fn decode_tight_jpeg(d: &mut Dec, r: RectHeader) -> Result<Outcome, Error> {
    use jpeg_decoder::PixelFormat as JpegPx;

    let clen = read_compact_length(d.conn, d.wait, d.budget)?;
    if u64::from(clen) > d.budget.remaining() {
        return Err(Error::LimitExceeded("update data exceeds per-update limit"));
    }
    // Compressed input staged in the reusable payload buffer (size already
    // charged to the budget above).
    ensure(&mut d.scratch.payload, clen as usize);
    let jpeg = &mut d.scratch.payload[..clen as usize];
    d.conn.read_into(jpeg, d.wait, d.budget)?;

    let w = u32::from(r.w);
    let h = u32::from(r.h);
    let px = w
        .checked_mul(h)
        .ok_or(Error::Protocol("rectangle size overflow"))? as usize;

    let mut jd = jpeg_decoder::Decoder::new(&jpeg[..]);
    jd.set_max_decoding_buffer_size(px * 4);
    let pixels = jd
        .decode()
        .map_err(|_| Error::Protocol("invalid Tight JPEG data"))?;
    let info = jd
        .info()
        .ok_or(Error::Protocol("Tight JPEG without frame header"))?;
    if u32::from(info.width) != w || u32::from(info.height) != h {
        return Err(Error::Protocol(
            "Tight JPEG dimensions do not match rectangle",
        ));
    }

    // Decode to 8-bit-per-channel RGB triplets or luminance, then convert
    // into the session's pixel format. (`jd.decode()` returning an owned
    // `Vec` is the one allocation here — it is jpeg-decoder's API; kept.)
    ensure(&mut d.scratch.rgba_out, px * 4);
    let rgba = &mut d.scratch.rgba_out[..px * 4];
    match info.pixel_format {
        JpegPx::RGB24 => {
            if pixels.len() != px * 3 {
                return Err(Error::Protocol("Tight JPEG pixel count mismatch"));
            }
            if d.pf.tight_is_888() {
                d.pf.tight_rgb_to_rgba(&pixels, px, rgba)?;
            } else {
                for i in 0..px {
                    let pixel =
                        rgb8_to_pixel(d.pf, pixels[i * 3], pixels[i * 3 + 1], pixels[i * 3 + 2]);
                    rgba[i * 4..i * 4 + 4].copy_from_slice(&d.pf.pixel_to_rgba(pixel));
                }
            }
        }
        JpegPx::L8 | JpegPx::L16 => {
            let per = if info.pixel_format == JpegPx::L16 {
                2
            } else {
                1
            };
            if pixels.len() != px * per {
                return Err(Error::Protocol("Tight JPEG pixel count mismatch"));
            }
            for i in 0..px {
                // 16-bit samples: the high byte is the 8-bit value.
                let v = pixels[i * per];
                if d.pf.tight_is_888() {
                    rgba[i * 4..i * 4 + 4].copy_from_slice(&[v, v, v, 255]);
                } else {
                    let pixel = rgb8_to_pixel(d.pf, v, v, v);
                    rgba[i * 4..i * 4 + 4].copy_from_slice(&d.pf.pixel_to_rgba(pixel));
                }
            }
        }
        JpegPx::CMYK32 => {
            return Err(Error::Unsupported("Tight JPEG CMYK pixel format"));
        }
    }
    d.fb.blit(u32::from(r.x), u32::from(r.y), w, h, rgba)?;
    Ok(frame(r))
}

/// Map 8-bit-per-channel RGB to a native pixel value of `pf`, rounding each
/// channel to the nearest representable value (used for Tight JPEG against
/// non-888 pixel formats).
fn rgb8_to_pixel(pf: &PixelFormat, r: u8, g: u8, b: u8) -> u32 {
    fn scale8(v: u8, max: u16) -> u32 {
        let m = u32::from(max);
        if m == 255 {
            u32::from(v)
        } else {
            (u32::from(v) * m + 127) / 255
        }
    }
    scale8(r, pf.red_max) << pf.red_shift
        | scale8(g, pf.green_max) << pf.green_shift
        | scale8(b, pf.blue_max) << pf.blue_shift
}

// ---------------------------------------------------------------------------
// Cursor pseudo-encoding
// ---------------------------------------------------------------------------

fn decode_cursor(d: &mut Dec, r: RectHeader) -> Result<Outcome, Error> {
    let pixels = rect_pixels(r.w, r.h)?;
    let bpp = d.pf.bytes_per_pixel();
    let px_bytes = pixels * bpp as u64;
    let mask_bytes = u64::from(r.w).div_ceil(8) * u64::from(r.h);
    let total = px_bytes
        .checked_add(mask_bytes)
        .ok_or(Error::Protocol("cursor size overflow"))?;
    if total > d.budget.remaining() {
        return Err(Error::LimitExceeded("update data exceeds per-update limit"));
    }
    // Wire pixels, converted RGBA and the alpha mask all stage through the
    // reusable buffers (disjoint fields, borrowed simultaneously).
    ensure(&mut d.scratch.payload, px_bytes as usize);
    let rgba = &mut d.scratch.payload[..px_bytes as usize];
    d.conn.read_into(rgba, d.wait, d.budget)?;
    // Convert to RGBA (pixel values, not CPIXELs).
    let count = pixels as usize;
    ensure(&mut d.scratch.rgba_out, count * 4);
    let converted = &mut d.scratch.rgba_out[..count * 4];
    d.pf.pixels_to_rgba(rgba, count, converted)?;
    let mb = mask_bytes as usize;
    ensure(&mut d.scratch.misc, mb);
    let mask = &mut d.scratch.misc[..mb];
    d.conn.read_into(mask, d.wait, d.budget)?;
    let row_bytes = u32::from(r.w).div_ceil(8) as usize;
    for i in 0..count {
        let x = i % r.w as usize;
        let y = i / r.w as usize;
        let bit_set = mask
            .get(y * row_bytes + x / 8)
            .is_some_and(|b| b & (0x80 >> (x % 8)) != 0);
        converted[i * 4 + 3] = u8::from(bit_set) * 255;
    }
    // The cursor pixels are an *owned* event payload (the caller keeps them
    // beyond this call) — this `.to_vec()` is the one allocation here that
    // staging reuse cannot remove.
    Ok(Outcome::Cursor {
        x: r.x,
        y: r.y,
        width: r.w,
        height: r.h,
        rgba: converted.to_vec(),
    })
}
