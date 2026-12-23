//! Decoder integration tests: Raw / CopyRect / RRE / Hextile / ZRLE / Tight
//! decode correctness, pseudo-encodings, and hostile-input handling
//! (out-of-screen rects, oversized updates, truncated zlib — all must be
//! `Err`, never a panic).

mod common;

use common::*;
use rfb_protocol::{Error, Event, Session};
use std::io::Write;
use std::time::Duration;

/// Pixel byte offset of cursor coordinate (x, y) in the 4-wide cursor.
fn px(x: usize, y: usize) -> usize {
    (y * 4 + x) * 4 + 3
}

/// Connect and swallow the handshake; returns the session.
fn connect_ok(port: u16) -> Session {
    Session::connect(&test_cfg(port)).unwrap()
}

/// Wait for the first Frame event.
fn expect_frame(session: &mut Session) -> (u16, u16, u16, u16) {
    match poll_until(session, |e| matches!(e, Event::Frame(_)), 3000) {
        Some(Event::Frame(r)) => (r.x, r.y, r.width, r.height),
        other => panic!("expected frame, got {other:?}"),
    }
}

#[test]
fn raw_full_screen_decode() {
    let (listener, port) = bind();
    let w = 16u16;
    let h = 12u16;
    let px = pattern(w, h, 0xAB);
    let p2 = px.clone();
    serve_once(listener, move |s| {
        handshake_none(s, 8, w, h, "raw");
        write_all(s, &update_header(1));
        write_all(s, &raw_rect(0, 0, w, h, &p2));
    });
    let mut session = connect_ok(port);
    let (x, y, rw, rh) = expect_frame(&mut session);
    assert_eq!((x, y, rw, rh), (0, 0, w, h));
    assert_eq!(session.framebuffer(), &px[..]);
}

#[test]
fn raw_partial_rect_only_touches_that_region() {
    let (listener, port) = bind();
    serve_once(listener, |s| {
        handshake_none(s, 8, 8, 8, "partial");
        // Two rects in one update: left half red, right half blue.
        let mut red = Vec::new();
        let mut blue = Vec::new();
        for _ in 0..8 * 4 {
            red.extend_from_slice(&[255, 0, 0, 255]);
            blue.extend_from_slice(&[0, 0, 255, 255]);
        }
        write_all(s, &update_header(2));
        write_all(s, &raw_rect(0, 0, 4, 8, &red));
        write_all(s, &raw_rect(4, 0, 4, 8, &blue));
    });
    let mut session = connect_ok(port);
    let _ = poll_until(&mut session, |e| matches!(e, Event::Frame(_)), 3000);
    let _ = poll_until(&mut session, |e| matches!(e, Event::Frame(_)), 3000);
    let fb = session.framebuffer();
    assert_eq!(&fb[0..4], &[255, 0, 0, 255]);
    assert_eq!(&fb[4 * 4..4 * 4 + 4], &[0, 0, 255, 255]);
}

#[test]
fn copyrect_decode() {
    let (listener, port) = bind();
    serve_once(listener, |s| {
        handshake_none(s, 8, 16, 16, "copy");
        // Fill the top-left quadrant with a pattern, then copy it to the
        // bottom-right quadrant.
        let src = pattern(8, 8, 0x5A);
        write_all(s, &update_header(2));
        write_all(s, &raw_rect(0, 0, 8, 8, &src));
        write_all(s, &copyrect_rect(8, 8, 8, 8, 0, 0));
    });
    let mut session = connect_ok(port);
    let _ = poll_until(&mut session, |e| matches!(e, Event::Frame(_)), 3000);
    let _ = poll_until(&mut session, |e| matches!(e, Event::Frame(_)), 3000);
    let fb = session.framebuffer();
    for y in 0..8 {
        for x in 0..8 {
            let a = (y * 16 + x) * 4;
            let b = ((y + 8) * 16 + (x + 8)) * 4;
            assert_eq!(&fb[a..a + 4], &fb[b..b + 4], "copyrect mismatch at {x},{y}");
        }
    }
}

#[test]
fn rre_decode() {
    let (listener, port) = bind();
    serve_once(listener, |s| {
        handshake_none(s, 8, 8, 8, "rre");
        let mut msg = rect_header(0, 0, 8, 8, 2);
        msg.extend_from_slice(&u32b(1)); // one subrect
        msg.extend_from_slice(&[10, 20, 30, 255]); // background
        msg.extend_from_slice(&[200, 100, 50, 255]); // subrect colour
        msg.extend_from_slice(&u16b(1)); // x
        msg.extend_from_slice(&u16b(1)); // y
        msg.extend_from_slice(&u16b(3)); // w
        msg.extend_from_slice(&u16b(2)); // h
        write_all(s, &update_header(1));
        write_all(s, &msg);
    });
    let mut session = connect_ok(port);
    let _ = poll_until(&mut session, |e| matches!(e, Event::Frame(_)), 3000);
    let fb = session.framebuffer();
    // Outside the subrect: background.
    assert_eq!(&fb[0..4], &[10, 20, 30, 255]);
    // Inside the subrect (1,1)-(3,2).
    let at = (8 + 1) * 4;
    assert_eq!(&fb[at..at + 4], &[200, 100, 50, 255]);
    let at = (2 * 8 + 3) * 4;
    assert_eq!(&fb[at..at + 4], &[200, 100, 50, 255]);
    // Below the subrect.
    let at = (3 * 8 + 1) * 4;
    assert_eq!(&fb[at..at + 4], &[10, 20, 30, 255]);
}

#[test]
fn hextile_decode_with_subrects() {
    let (listener, port) = bind();
    serve_once(listener, |s| {
        handshake_none(s, 8, 32, 16, "hex");
        let mut msg = rect_header(0, 0, 32, 16, 5);
        // Tile (0,0) 16x16: bg red, fg blue, 2 coloured subrects.
        msg.push(2 | 4 | 8 | 16); // BG|FG|SUBRECTS|COLORED
        msg.extend_from_slice(&[255, 0, 0, 255]); // bg
        msg.extend_from_slice(&[0, 0, 255, 255]); // fg (unused, but set)
        msg.push(2); // two subrects
                     // subrect 1: colour green, x=1 y=2, w=3 h=4
        msg.extend_from_slice(&[0, 255, 0, 255]);
        msg.push((1 << 4) | 2);
        msg.push(((3 - 1) << 4) | (4 - 1));
        // subrect 2: colour white, x=10 y=10, w=5 h=5
        msg.extend_from_slice(&[255, 255, 255, 255]);
        msg.push((10 << 4) | 10);
        msg.push(((5 - 1) << 4) | (5 - 1));
        // Tile (16,0) 16x16: raw pixels.
        msg.push(1); // RAW
        for i in 0..16 * 16 {
            let v = (i % 251) as u8;
            msg.extend_from_slice(&[v, v.wrapping_add(1), v.wrapping_add(2), 255]);
        }
        write_all(s, &update_header(1));
        write_all(s, &msg);
    });
    let mut session = connect_ok(port);
    let _ = poll_until(&mut session, |e| matches!(e, Event::Frame(_)), 3000);
    let fb = session.framebuffer();
    // Background red at (0,0).
    assert_eq!(&fb[0..4], &[255, 0, 0, 255]);
    // Green subrect at (1,2).
    let at = (2 * 32 + 1) * 4;
    assert_eq!(&fb[at..at + 4], &[0, 255, 0, 255]);
    // White subrect at (10,10) size 5.
    let at = (10 * 32 + 10) * 4;
    assert_eq!(&fb[at..at + 4], &[255, 255, 255, 255]);
    let at = (14 * 32 + 14) * 4;
    assert_eq!(&fb[at..at + 4], &[255, 255, 255, 255]);
    // Right edge of tile 0 untouched by subrects: red.
    let at = (15 * 32 + 15) * 4;
    assert_eq!(&fb[at..at + 4], &[255, 0, 0, 255]);
    // Raw tile pixel (16,0): v=0 -> [0,1,2,255].
    assert_eq!(&fb[16 * 4..16 * 4 + 4], &[0, 1, 2, 255]);
    // Raw tile pixel (17,1): i = 1*16+1 = 17 -> v=17.
    let at = (32 + 17) * 4;
    assert_eq!(&fb[at..at + 4], &[17, 18, 19, 255]);
}

// ---------------------------------------------------------------------------
// ZRLE
// ---------------------------------------------------------------------------

/// Build one ZRLE tile body (uncompressed) of raw CPIXEL data.
fn zrle_raw_tile(w: usize, h: usize, salt: u8) -> Vec<u8> {
    let mut v = vec![0u8]; // subencoding 0 = raw
    for i in 0..w * h {
        v.push(i as u8 ^ salt);
        v.push((i as u8).wrapping_add(salt));
        v.push(salt);
    }
    v
}

/// Solid-tile body (subencoding 1 + one CPIXEL).
fn zrle_solid_tile(rgba: [u8; 3]) -> Vec<u8> {
    vec![1u8, rgba[0], rgba[1], rgba[2]]
}

#[test]
fn zrle_raw_and_solid_tiles() {
    let (listener, port) = bind();
    serve_once(listener, |s| {
        handshake_none(s, 8, 128, 64, "zrle");
        // Rect 0,0,128,64 = tiles (0,0) and (64,0) per tile row.
        let mut tiles = Vec::new();
        tiles.extend_from_slice(&zrle_raw_tile(64, 64, 0x11));
        tiles.extend_from_slice(&zrle_solid_tile([9, 8, 7]));
        write_all(s, &update_header(1));
        write_all(s, &zrle_rect(0, 0, 128, 64, &tiles));
    });
    let mut session = connect_ok(port);
    let _ = poll_until(&mut session, |e| matches!(e, Event::Frame(_)), 3000);
    let fb = session.framebuffer();
    // Raw tile pixel (0,0): [0^0x11, 0+0x11, 0x11].
    assert_eq!(&fb[0..4], &[0x11, 0x11, 0x11, 255]);
    // Raw tile pixel at fb (x=3, y=2): framebuffer offset 2*128+3, tile
    // offset 2*64+3 -> salted value of tile index 131.
    let fb_idx = 2usize * 128 + 3;
    let tile_idx = 2usize * 64 + 3;
    assert_eq!(
        &fb[fb_idx * 4..fb_idx * 4 + 4],
        &[
            (tile_idx as u8) ^ 0x11,
            (tile_idx as u8).wrapping_add(0x11),
            0x11,
            255
        ]
    );
    // Solid tile at x=64: [9,8,7].
    assert_eq!(&fb[64 * 4..64 * 4 + 4], &[9, 8, 7, 255]);
}

#[test]
fn zrle_packed_palette_tile() {
    let (listener, port) = bind();
    serve_once(listener, |s| {
        handshake_none(s, 8, 16, 8, "zrlepal");
        // Tile 16x8, palette of 4 colours (2 bits per index), 4 palette
        // entries as CPIXELs, then rows of 4 bytes each (16 px * 2 bits).
        let mut tile = vec![4u8]; // palette size 4
        tile.extend_from_slice(&[10, 0, 0]); // palette[0] R
        tile.extend_from_slice(&[0, 20, 0]); // palette[1] G
        tile.extend_from_slice(&[0, 0, 30]); // palette[2] B
        tile.extend_from_slice(&[40, 40, 40]); // palette[3] grey
                                               // Rows: index pattern col%4.
        for _row in 0..8 {
            let mut byte = 0u8;
            for col in 0..16 {
                byte = (byte << 2) | (col % 4) as u8;
                if col % 4 == 3 {
                    tile.push(byte);
                }
            }
        }
        write_all(s, &update_header(1));
        write_all(s, &zrle_rect(0, 0, 16, 8, &tile));
    });
    let mut session = connect_ok(port);
    let _ = poll_until(&mut session, |e| matches!(e, Event::Frame(_)), 3000);
    let fb = session.framebuffer();
    assert_eq!(&fb[0..4], &[10, 0, 0, 255]); // col 0 -> palette[0]
    assert_eq!(&fb[4..8], &[0, 20, 0, 255]); // col 1 -> palette[1]
    assert_eq!(&fb[8..12], &[0, 0, 30, 255]); // col 2
    assert_eq!(&fb[12..16], &[40, 40, 40, 255]); // col 3
                                                 // Row 3, col 5 -> palette[1].
    let at = (3 * 16 + 5) * 4;
    assert_eq!(&fb[at..at + 4], &[0, 20, 0, 255]);
}

/// F9 regression: a packed-palette ZRLE tile whose *rows differ* must keep
/// every row's own pixels. (The pre-existing test used the same index
/// pattern on every row, which hides a row-offset bug where each row was
/// blitted from tile offset 0 — i.e. row 0's pixels repeated everywhere.)
#[test]
fn zrle_packed_palette_distinct_rows() {
    let (listener, port) = bind();
    serve_once(listener, |s| {
        handshake_none(s, 8, 16, 8, "zrlepal2");
        // Tile 16x8, palette of 4 colours (2 bits per index).
        let mut tile = vec![4u8]; // palette size 4, packed (not RLE)
        tile.extend_from_slice(&[10, 0, 0]); // palette[0]
        tile.extend_from_slice(&[0, 20, 0]); // palette[1]
        tile.extend_from_slice(&[0, 0, 30]); // palette[2]
        tile.extend_from_slice(&[40, 40, 40]); // palette[3]
                                               // Row r uses palette index (r % 4) for every column: 2 bits each,
                                               // MSB first => every byte of the row is idx * 0b01010101.
        for row in 0..8u8 {
            let idx = row % 4;
            let byte = idx.wrapping_mul(0x55);
            for _ in 0..4 {
                // 16 px * 2 bits = 4 bytes per row.
                tile.push(byte);
            }
        }
        write_all(s, &update_header(1));
        write_all(s, &zrle_rect(0, 0, 16, 8, &tile));
    });
    let mut session = connect_ok(port);
    let _ = poll_until(&mut session, |e| matches!(e, Event::Frame(_)), 3000);
    let fb = session.framebuffer();
    let pal = [
        [10, 0, 0, 255],
        [0, 20, 0, 255],
        [0, 0, 30, 255],
        [40, 40, 40, 255],
    ];
    for row in 0..8usize {
        let at = (row * 16) * 4; // col 0 of this row
        assert_eq!(
            &fb[at..at + 4],
            &pal[row % 4][..],
            "row {row} must show palette[{}], got {:?}",
            row % 4,
            &fb[at..at + 4]
        );
        // Also spot-check the last column of every row.
        let at = (row * 16 + 15) * 4;
        assert_eq!(&fb[at..at + 4], &pal[row % 4][..], "row {row} col 15");
    }
}

#[test]
fn zrle_plain_rle_tile() {
    let (listener, port) = bind();
    serve_once(listener, |s| {
        handshake_none(s, 8, 16, 16, "zrlerle");
        // One tile: run of 100 px red, then run of 156 px blue (=256 total).
        let mut tile = vec![128u8]; // plain RLE
        tile.extend_from_slice(&[200, 0, 0]); // red CPIXEL
        tile.push(99); // run length = 1 + 99 = 100
        tile.extend_from_slice(&[0, 0, 200]); // blue CPIXEL
        tile.push(155); // run length = 1 + 155 = 156
        write_all(s, &update_header(1));
        write_all(s, &zrle_rect(0, 0, 16, 16, &tile));
    });
    let mut session = connect_ok(port);
    let _ = poll_until(&mut session, |e| matches!(e, Event::Frame(_)), 3000);
    let fb = session.framebuffer();
    assert_eq!(&fb[0..4], &[200, 0, 0, 255]);
    let at = 99 * 4;
    assert_eq!(&fb[at..at + 4], &[200, 0, 0, 255]); // last red pixel
    let at = 100 * 4;
    assert_eq!(&fb[at..at + 4], &[0, 0, 200, 255]); // first blue pixel
    let at = 255 * 4;
    assert_eq!(&fb[at..at + 4], &[0, 0, 200, 255]); // last pixel
}

#[test]
fn zrle_palette_rle_tile() {
    let (listener, port) = bind();
    serve_once(listener, |s| {
        handshake_none(s, 8, 16, 16, "zrleprle");
        // subencoding 130 -> palette size 2; palette + runs.
        let mut tile = vec![130u8];
        tile.extend_from_slice(&[1, 2, 3]); // palette[0]
        tile.extend_from_slice(&[4, 5, 6]); // palette[1]
                                            // index 0, run length 10 (bit7 set; len = 1 + 9)
        tile.push(0x80);
        tile.push(9);
        // index 1, run length 1 (plain index byte)
        tile.push(1);
        // index 0 for the remaining 245 pixels: len = 1 + 244
        tile.push(0x80);
        tile.push(244);
        write_all(s, &update_header(1));
        write_all(s, &zrle_rect(0, 0, 16, 16, &tile));
    });
    let mut session = connect_ok(port);
    let _ = poll_until(&mut session, |e| matches!(e, Event::Frame(_)), 3000);
    let fb = session.framebuffer();
    assert_eq!(&fb[0..4], &[1, 2, 3, 255]); // palette[0]
    let at = 10 * 4;
    assert_eq!(&fb[at..at + 4], &[4, 5, 6, 255]); // palette[1], single run
    let at = 11 * 4;
    assert_eq!(&fb[at..at + 4], &[1, 2, 3, 255]); // long palette-0 run
    let at = 255 * 4;
    assert_eq!(&fb[at..at + 4], &[1, 2, 3, 255]);
}

#[test]
fn zrle_stream_continues_across_rects() {
    let (listener, port) = bind();
    serve_once(listener, |s| {
        handshake_none(s, 8, 16, 16, "zrlecont");
        // TWO ZRLE rects in one update sharing ONE zlib stream: the server
        // sync-flushes at the rect boundary, so the compressed bytes split
        // exactly there while the inflate state carries over.
        use flate2::write::ZlibEncoder;
        use flate2::Compression;
        use std::io::Write as _;
        let mut e = ZlibEncoder::new(Vec::new(), Compression::default());
        e.write_all(&zrle_solid_tile([1, 1, 1])).unwrap();
        e.flush().unwrap(); // Z_SYNC_FLUSH ends rect 1's zlibData
        let part1 = e.get_ref().clone();
        e.write_all(&zrle_solid_tile([2, 2, 2])).unwrap();
        let whole = e.finish().unwrap();
        let part2 = &whole[part1.len()..];
        let mut msg = Vec::new();
        msg.extend_from_slice(&rect_header(0, 0, 16, 16, 16));
        msg.extend_from_slice(&u32b(part1.len() as u32));
        msg.extend_from_slice(&part1);
        msg.extend_from_slice(&rect_header(0, 0, 16, 16, 16));
        msg.extend_from_slice(&u32b(part2.len() as u32));
        msg.extend_from_slice(part2);
        write_all(s, &update_header(2));
        write_all(s, &msg);
    });
    let mut session = connect_ok(port);
    let _ = poll_until(&mut session, |e| matches!(e, Event::Frame(_)), 3000);
    let _ = poll_until(&mut session, |e| matches!(e, Event::Frame(_)), 3000);
    let fb = session.framebuffer();
    assert_eq!(&fb[0..4], &[2, 2, 2, 255], "second rect must overwrite");
}

#[test]
fn zrle_corrupt_zlib_is_error_not_panic() {
    let (listener, port) = bind();
    serve_once(listener, |s| {
        handshake_none(s, 8, 16, 16, "zrlebad");
        let mut msg = rect_header(0, 0, 16, 16, 16);
        msg.extend_from_slice(&u32b(20));
        msg.extend_from_slice(&[
            0xDE, 0xAD, 0xBE, 0xEF, 0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15,
        ]);
        write_all(s, &update_header(1));
        write_all(s, &msg);
    });
    let mut session = connect_ok(port);
    let err = loop {
        match session.poll(Duration::from_millis(50)) {
            Ok(Some(_)) => continue,
            Ok(None) => continue,
            Err(e) => break e,
        }
    };
    assert!(matches!(err, Error::Protocol(_)), "got: {err}");
}

#[test]
fn zrle_truncated_zlib_stream_is_error() {
    let (listener, port) = bind();
    serve_once(listener, |s| {
        handshake_none(s, 8, 16, 16, "zrletrunc");
        // Valid zlib header but the stream ends before producing the tile.
        let mut msg = rect_header(0, 0, 16, 16, 16);
        let compressed = zlib_compress(&[0u8; 4]); // far too little data
        msg.extend_from_slice(&u32b(compressed.len() as u32));
        msg.extend_from_slice(&compressed);
        write_all(s, &update_header(1));
        write_all(s, &msg);
    });
    let mut session = connect_ok(port);
    let err = loop {
        match session.poll(Duration::from_millis(50)) {
            Ok(Some(_)) => continue,
            Ok(None) => continue,
            Err(e) => break e,
        }
    };
    assert!(
        matches!(
            err,
            Error::Protocol(_) | Error::Disconnected | Error::IdleTimeout
        ),
        "got: {err}"
    );
}

// ---------------------------------------------------------------------------
// Tight
// ---------------------------------------------------------------------------

#[test]
fn tight_fill_decode() {
    let (listener, port) = bind();
    serve_once(listener, |s| {
        handshake_none(s, 8, 16, 16, "tightfill");
        // Control byte: high nibble 8 = fill, low nibble 0 = no resets.
        let mut msg = rect_header(2, 3, 10, 5, 7);
        msg.push(0x80);
        msg.extend_from_slice(&[11, 22, 33]); // RGB triplet
        write_all(s, &update_header(1));
        write_all(s, &msg);
    });
    let mut session = connect_ok(port);
    let _ = poll_until(&mut session, |e| matches!(e, Event::Frame(_)), 3000);
    let fb = session.framebuffer();
    for y in 3..8 {
        for x in 2..12 {
            let at = (y * 16 + x) * 4;
            assert_eq!(&fb[at..at + 4], &[11, 22, 33, 255], "at {x},{y}");
        }
    }
}

#[test]
fn tight_basic_small_inline_decode() {
    let (listener, port) = bind();
    serve_once(listener, |s| {
        handshake_none(s, 8, 4, 4, "tightsmall");
        // 1x3 rect: rowSize = 3, dataSize = 9 < 12 -> uncompressed inline.
        let mut msg = rect_header(1, 1, 1, 3, 7);
        msg.push(0x00); // basic, stream 0, no filter
        msg.extend_from_slice(&[10, 20, 30, 40, 50, 60, 70, 80, 90]);
        write_all(s, &update_header(1));
        write_all(s, &msg);
    });
    let mut session = connect_ok(port);
    let _ = poll_until(&mut session, |e| matches!(e, Event::Frame(_)), 3000);
    let fb = session.framebuffer();
    let at = (4 + 1) * 4;
    assert_eq!(&fb[at..at + 4], &[10, 20, 30, 255]);
    let at = (3 * 4 + 1) * 4;
    assert_eq!(&fb[at..at + 4], &[70, 80, 90, 255]);
}

#[test]
fn tight_basic_zlib_copy_decode() {
    let (listener, port) = bind();
    serve_once(listener, |s| {
        handshake_none(s, 8, 32, 8, "tightzlib");
        // 32x8 rect: dataSize = 32*3*8 = 768 >= 12 -> compact length + zlib.
        let mut raw = Vec::new();
        for i in 0..32 * 8 {
            raw.push(i as u8);
            raw.push((i as u8).wrapping_add(100));
            raw.push(0x42);
        }
        let compressed = zlib_compress(&raw);
        let mut msg = rect_header(0, 0, 32, 8, 7);
        msg.push(0x00); // stream 0, no filter
                        // Compact length encoding (1-3 bytes, 7+7+8 bits).
        let clen = compressed.len() as u32;
        if clen < 128 {
            msg.push(clen as u8);
        } else {
            msg.push(0x80 | (clen & 0x7F) as u8);
            msg.push((clen >> 7) as u8);
        }
        msg.extend_from_slice(&compressed);
        write_all(s, &update_header(1));
        write_all(s, &msg);
    });
    let mut session = connect_ok(port);
    let _ = poll_until(&mut session, |e| matches!(e, Event::Frame(_)), 3000);
    let fb = session.framebuffer();
    let i = 3usize * 32 + 5;
    assert_eq!(
        &fb[i * 4..i * 4 + 4],
        &[(i as u8), (i as u8).wrapping_add(100), 0x42, 255]
    );
}

#[test]
fn tight_palette_decode() {
    let (listener, port) = bind();
    serve_once(listener, |s| {
        handshake_none(s, 8, 8, 8, "tightpal");
        // 8x8 rect with a 2-entry palette (1-bit indices).
        // dataSize (indices) = ceil(8/8) * 8 = 8 >= 12? No: 8 < 12 ->
        // uncompressed inline index bytes. Palette read from the wire.
        let mut msg = rect_header(0, 0, 8, 8, 7);
        msg.push(0x40); // high nibble 4 = explicit filter + stream 0
        msg.push(1); // palette filter
        msg.push(1); // palSize - 1 = 1 -> 2 entries
        msg.extend_from_slice(&[255, 0, 0]); // palette[0]
        msg.extend_from_slice(&[0, 0, 255]); // palette[1]
                                             // 8 index bytes, one per row: row 0-3 = 0b10101010, rows 4-7 = 0.
        for row in 0..8 {
            if row < 4 {
                msg.push(0b1010_1010);
            } else {
                msg.push(0);
            }
        }
        write_all(s, &update_header(1));
        write_all(s, &msg);
    });
    let mut session = connect_ok(port);
    let _ = poll_until(&mut session, |e| matches!(e, Event::Frame(_)), 3000);
    let fb = session.framebuffer();
    // Index bytes 0b1010_1010, MSB first: (0,0)=1, (1,0)=0, (2,0)=1 ...
    assert_eq!(&fb[0..4], &[0, 0, 255, 255]); // (0,0) index 1 -> blue
    let at = 4;
    assert_eq!(&fb[at..at + 4], &[255, 0, 0, 255]); // (1,0) index 0 -> red
    let at = (5 * 8 + 5) * 4;
    assert_eq!(&fb[at..at + 4], &[255, 0, 0, 255]); // row 5 all index 0
}

#[test]
fn tight_gradient_decode() {
    let (listener, port) = bind();
    serve_once(listener, |s| {
        handshake_none(s, 8, 4, 4, "tightgrad");
        // 2x1 rect: dataSize = 2*3 = 6 < 12 -> inline. Gradient filter.
        let mut msg = rect_header(0, 0, 2, 1, 7);
        msg.push(0x40); // high nibble 4 = explicit filter + stream 0
        msg.push(2); // gradient
        msg.extend_from_slice(&[10, 20, 30, 5, 5, 5]);
        write_all(s, &update_header(1));
        write_all(s, &msg);
    });
    let mut session = connect_ok(port);
    let _ = poll_until(&mut session, |e| matches!(e, Event::Frame(_)), 3000);
    let fb = session.framebuffer();
    // First pixel: in + prevRow(0) = [10,20,30].
    assert_eq!(&fb[0..4], &[10, 20, 30, 255]);
    // Second pixel: est = prevRow[x] + pix - prevRow[x-1] = 0+10-0 = 10 etc;
    // pix = in + est = [5+10, 5+20, 5+30] = [15,25,35].
    assert_eq!(&fb[4..8], &[15, 25, 35, 255]);
}

// ---------------------------------------------------------------------------
// Tight JPEG (sub-encoding 9) — real JPEG fixtures
// ---------------------------------------------------------------------------
//
// Both fixtures are 8x8 solid mid-grey (#808080, JPEG quality 75, generated
// with ImageMagick). A flat block is DC-only in the DCT domain and the DC
// coefficient of grey-128 is exactly zero, so the decoded pixels are exactly
// (128, 128, 128) regardless of the quantisation tables — the assertions
// below pin the full pipeline: compact-length framing, jpeg-decoder output
// (RGB24 / L8), RGBA conversion and framebuffer blit.

/// 8x8 grey JPEG, single component (decodes as L8 luminance).
const FIXTURE_JPEG_GRAY: [u8; 159] = [
    255, 216, 255, 224, 0, 16, 74, 70, 73, 70, 0, 1, 1, 0, 0, 1, 0, 1, 0, 0, 255, 219, 0, 67, 0, 8,
    6, 6, 7, 6, 5, 8, 7, 7, 7, 9, 9, 8, 10, 12, 20, 13, 12, 11, 11, 12, 25, 18, 19, 15, 20, 29, 26,
    31, 30, 29, 26, 28, 28, 32, 36, 46, 39, 32, 34, 44, 35, 28, 28, 40, 55, 41, 44, 48, 49, 52, 52,
    52, 31, 39, 57, 61, 56, 50, 60, 46, 51, 52, 50, 255, 192, 0, 11, 8, 0, 8, 0, 8, 1, 1, 17, 0,
    255, 196, 0, 20, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 255, 196, 0, 20, 16, 1,
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 255, 218, 0, 8, 1, 1, 0, 0, 63, 0, 63, 255,
    217,
];

/// 8x8 grey JPEG, three components YCbCr (decodes as RGB24 — the form real
/// TightVNC servers send).
const FIXTURE_JPEG_COLOR: [u8; 283] = [
    255, 216, 255, 224, 0, 16, 74, 70, 73, 70, 0, 1, 1, 0, 0, 1, 0, 1, 0, 0, 255, 219, 0, 67, 0, 8,
    6, 6, 7, 6, 5, 8, 7, 7, 7, 9, 9, 8, 10, 12, 20, 13, 12, 11, 11, 12, 25, 18, 19, 15, 20, 29, 26,
    31, 30, 29, 26, 28, 28, 32, 36, 46, 39, 32, 34, 44, 35, 28, 28, 40, 55, 41, 44, 48, 49, 52, 52,
    52, 31, 39, 57, 61, 56, 50, 60, 46, 51, 52, 50, 255, 219, 0, 67, 1, 9, 9, 9, 12, 11, 12, 24,
    13, 13, 24, 50, 33, 28, 33, 50, 50, 50, 50, 50, 50, 50, 50, 50, 50, 50, 50, 50, 50, 50, 50, 50,
    50, 50, 50, 50, 50, 50, 50, 50, 50, 50, 50, 50, 50, 50, 50, 50, 50, 50, 50, 50, 50, 50, 50, 50,
    50, 50, 50, 50, 50, 50, 50, 50, 50, 255, 192, 0, 17, 8, 0, 8, 0, 8, 3, 1, 34, 0, 2, 17, 1, 3,
    17, 1, 255, 196, 0, 20, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 255, 196, 0, 20,
    16, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 255, 196, 0, 20, 1, 1, 0, 0, 0, 0, 0, 0,
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 255, 196, 0, 20, 17, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    0, 0, 255, 218, 0, 12, 3, 1, 0, 2, 17, 3, 17, 0, 63, 0, 0, 15, 255, 217,
];

/// Serve one Tight JPEG rect (control byte 0x9? = sub-encoding 9) with the
/// given compact length and payload.
fn tight_jpeg_rect(x: u16, y: u16, w: u16, h: u16, jpeg: &[u8]) -> Vec<u8> {
    let mut msg = rect_header(x, y, w, h, 7);
    msg.push(0x90); // control: stream resets 0, sub-encoding 9 (JPEG)
                    // Compact length: low 7 bits per byte, high bit = "another byte follows".
    let len = jpeg.len();
    assert!(len < 1 << 14, "fixtures are tiny");
    if len < 0x80 {
        msg.push(len as u8);
    } else {
        msg.push(0x80 | (len & 0x7F) as u8);
        msg.push(((len >> 7) & 0x7F) as u8);
    }
    msg.extend_from_slice(jpeg);
    msg
}

fn expect_poll_error(session: &mut Session) -> Error {
    loop {
        match session.poll(Duration::from_millis(50)) {
            Ok(Some(_)) => continue,
            Ok(None) => continue,
            Err(e) => return e,
        }
    }
}

#[test]
fn tight_jpeg_color_rect_decodes_pixels() {
    let (listener, port) = bind();
    serve_once(listener, |s| {
        handshake_none(s, 8, 16, 16, "tightjpgc");
        write_all(s, &update_header(1));
        write_all(s, &tight_jpeg_rect(4, 4, 8, 8, &FIXTURE_JPEG_COLOR));
    });
    let mut session = connect_ok(port);
    let (x, y, rw, rh) = expect_frame(&mut session);
    assert_eq!((x, y, rw, rh), (4, 4, 8, 8));
    // Every decoded pixel is exactly grey 128 (flat DC-only blocks).
    let fb = session.framebuffer();
    for row in 0..8usize {
        for col in 0..8usize {
            let at = ((4 + row) * 16 + (4 + col)) * 4;
            assert_eq!(
                &fb[at..at + 4],
                &[128, 128, 128, 255],
                "pixel ({col},{row})"
            );
        }
    }
}

#[test]
fn tight_jpeg_grayscale_rect_decodes_pixels() {
    let (listener, port) = bind();
    serve_once(listener, |s| {
        handshake_none(s, 8, 8, 8, "tightjpgg");
        write_all(s, &update_header(1));
        write_all(s, &tight_jpeg_rect(0, 0, 8, 8, &FIXTURE_JPEG_GRAY));
    });
    let mut session = connect_ok(port);
    expect_frame(&mut session);
    for px in session.framebuffer().chunks(4) {
        assert_eq!(px, &[128, 128, 128, 255]);
    }
}

#[test]
fn tight_jpeg_dimension_mismatch_is_error() {
    // The JPEG is 8x8 but the rectangle claims 4x4: must be a clean error.
    let (listener, port) = bind();
    serve_once(listener, |s| {
        handshake_none(s, 8, 16, 16, "tightjpgm");
        write_all(s, &update_header(1));
        write_all(s, &tight_jpeg_rect(0, 0, 4, 4, &FIXTURE_JPEG_GRAY));
    });
    let mut session = connect_ok(port);
    let err = expect_poll_error(&mut session);
    assert!(matches!(err, Error::Protocol(_)), "got: {err}");
}

#[test]
fn tight_jpeg_corrupt_data_is_error_not_panic() {
    let (listener, port) = bind();
    serve_once(listener, |s| {
        handshake_none(s, 8, 16, 16, "tightjpgx");
        // Control byte high nibble 9 = JPEG, but the payload is garbage.
        let mut msg = rect_header(0, 0, 8, 8, 7);
        msg.push(0x90);
        msg.push(0x7F); // compact length
        msg.extend_from_slice(&[0xFF; 5]);
        write_all(s, &update_header(1));
        write_all(s, &msg);
    });
    let mut session = connect_ok(port);
    let err = expect_poll_error(&mut session);
    assert!(
        matches!(err, Error::Protocol(_) | Error::Disconnected),
        "got: {err}"
    );
}

#[test]
fn tight_corrupt_zlib_is_error_not_panic() {
    let (listener, port) = bind();
    serve_once(listener, |s| {
        handshake_none(s, 8, 16, 16, "tightbad");
        // 16x16 rect: dataSize = 16*3*16 = 768 >= 12 -> compressed path.
        let mut msg = rect_header(0, 0, 16, 16, 7);
        msg.push(0x00);
        msg.push(10); // compact length 10
        msg.extend_from_slice(&[0x78, 0x9C, 1, 2, 3, 4, 5, 6, 7, 8]); // garbage
        write_all(s, &update_header(1));
        write_all(s, &msg);
    });
    let mut session = connect_ok(port);
    let err = loop {
        match session.poll(Duration::from_millis(50)) {
            Ok(Some(_)) => continue,
            Ok(None) => continue,
            Err(e) => break e,
        }
    };
    assert!(
        matches!(err, Error::Protocol(_) | Error::Disconnected),
        "got: {err}"
    );
}

// ---------------------------------------------------------------------------
// Pseudo-encodings
// ---------------------------------------------------------------------------

#[test]
fn desktop_size_resizes_and_preserves_top_left() {
    let (listener, port) = bind();
    serve_once(listener, |s| {
        handshake_none(s, 8, 8, 8, "resize");
        // First fill the screen red.
        let mut red = Vec::new();
        for _ in 0..8 * 8 {
            red.extend_from_slice(&[255, 0, 0, 255]);
        }
        write_all(s, &update_header(1));
        write_all(s, &raw_rect(0, 0, 8, 8, &red));
        // Then resize to 12x6 (DesktopSize pseudo-encoding, no payload).
        write_all(s, &update_header(1));
        write_all(s, &rect_header(0, 0, 12, 6, -223));
        // Then paint a small blue rect in the new area.
        let mut blue = Vec::new();
        for _ in 0..2 * 2 {
            blue.extend_from_slice(&[0, 0, 255, 255]);
        }
        write_all(s, &update_header(1));
        write_all(s, &raw_rect(10, 4, 2, 2, &blue));
    });
    let mut session = connect_ok(port);
    let _ = poll_until(&mut session, |e| matches!(e, Event::Frame(_)), 3000);
    let ev = poll_until(
        &mut session,
        |e| matches!(e, Event::DesktopSize { .. }),
        3000,
    )
    .unwrap();
    match ev {
        Event::DesktopSize { width, height } => assert_eq!((width, height), (12, 6)),
        other => panic!("{other:?}"),
    }
    assert_eq!(session.framebuffer_size(), (12, 6));
    // Top-left must still be red (preserved).
    assert_eq!(&session.framebuffer()[0..4], &[255, 0, 0, 255]);
    let _ = poll_until(&mut session, |e| matches!(e, Event::Frame(_)), 3000);
    // Blue rect in the newly exposed area.
    let at = (4 * 12 + 10) * 4;
    assert_eq!(&session.framebuffer()[at..at + 4], &[0, 0, 255, 255]);
}

#[test]
fn last_rect_ends_update_early() {
    let (listener, port) = bind();
    serve_once(listener, |s| {
        handshake_none(s, 8, 8, 8, "lastrect");
        // Header claims 2 rects, but the second is a last-rect marker.
        let mut one = Vec::new();
        for _ in 0..8 * 8 {
            one.extend_from_slice(&[1, 2, 3, 255]);
        }
        write_all(s, &update_header(2));
        write_all(s, &raw_rect(0, 0, 8, 8, &one));
        write_all(s, &rect_header(0, 0, 0, 0, -224));
        // Immediately follow with a Bell — proves the update ended.
        write_all(s, &[2]);
    });
    let mut session = connect_ok(port);
    let _ = poll_until(&mut session, |e| matches!(e, Event::Frame(_)), 3000);
    let bell = poll_until(&mut session, |e| matches!(e, Event::Bell), 3000);
    assert!(bell.is_some(), "update must end at last-rect");
}

#[test]
fn led_state_is_silent() {
    let (listener, port) = bind();
    serve_once(listener, |s| {
        handshake_none(s, 8, 8, 8, "led");
        let mut msg = rect_header(0, 0, 0, 0, -261);
        msg.push(0x01); // scroll lock on
        msg.push(0x00); // padding
        write_all(s, &update_header(1));
        write_all(s, &msg);
        write_all(s, &[2]); // Bell afterwards
    });
    let mut session = connect_ok(port);
    let bell = poll_until(&mut session, |e| matches!(e, Event::Bell), 3000);
    assert!(bell.is_some(), "LEDState must be consumed silently");
}

#[test]
fn cursor_pseudo_decode_with_alpha_mask() {
    let (listener, port) = bind();
    serve_once(listener, |s| {
        handshake_none(s, 8, 8, 8, "cursor");
        // 4x2 cursor at hotspot (2,3). Pixels then mask (row stride 1 byte).
        let mut msg = rect_header(2, 3, 4, 2, -239);
        for i in 0..8 {
            msg.extend_from_slice(&[i * 10, 50, 60, 0]);
        }
        // MSB first: row 0 -> pixels 0,2,4,6 visible; row 1 -> pixel 1 visible.
        msg.push(0b1010_1010);
        msg.push(0b0100_0000);
        write_all(s, &update_header(1));
        write_all(s, &msg);
    });
    let mut session = connect_ok(port);
    let ev = poll_until(&mut session, |e| matches!(e, Event::Cursor { .. }), 3000).unwrap();
    match ev {
        Event::Cursor {
            x,
            y,
            width,
            height,
            rgba,
        } => {
            assert_eq!((x, y, width, height), (2, 3, 4, 2));
            assert_eq!(rgba.len(), 32);
            // Cursor is 4 px wide: pixels 0..3 = row 0 (mask 0b1010_1010,
            // MSB first), pixels 4..7 = row 1 (mask 0b0100_0000).
            assert_eq!(rgba[px(0, 0)], 255); // (0,0) visible
            assert_eq!(rgba[px(1, 0)], 0); // (1,0) masked
            assert_eq!(rgba[px(2, 0)], 255); // (2,0) visible
            assert_eq!(rgba[px(3, 0)], 0); // (3,0) masked
            assert_eq!(rgba[px(0, 1)], 0); // (0,1) masked
            assert_eq!(rgba[px(1, 1)], 255); // (1,1) visible
            assert_eq!(rgba[px(2, 1)], 0); // (2,1) masked
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn hextile_foreground_carries_over_plain_tiles() {
    // Positive control: a tile without ForegroundSpecified reuses the
    // foreground of the previous (non-raw, non-colored) tile.
    let (listener, port) = bind();
    serve_once(listener, |s| {
        handshake_none(s, 8, 32, 16, "hexfg");
        let mut msg = rect_header(0, 0, 32, 16, 5);
        // Tile 0: bg red, fg blue, one fg subrect.
        msg.push(2 | 4 | 8);
        msg.extend_from_slice(&[255, 0, 0, 255]); // bg
        msg.extend_from_slice(&[0, 0, 255, 255]); // fg
        msg.push(1);
        msg.push((2 << 4) | 3); // x=2, y=3
        msg.push(0); // w=1, h=1
                     // Tile 1: bg green, NO fg bit — subrect must use the carried fg.
        msg.push(2 | 8);
        msg.extend_from_slice(&[0, 255, 0, 255]); // bg
        msg.push(1);
        msg.push((4 << 4) | 5);
        msg.push(0);
        write_all(s, &update_header(1));
        write_all(s, &msg);
    });
    let mut session = connect_ok(port);
    let _ = poll_until(&mut session, |e| matches!(e, Event::Frame(_)), 3000);
    let fb = session.framebuffer();
    // Tile 0 subrect at (2,3): carried... explicitly set fg = blue.
    let at = (3 * 32 + 2) * 4;
    assert_eq!(&fb[at..at + 4], &[0, 0, 255, 255]);
    // Tile 1 subrect at (16+4, 5): foreground carried over = blue.
    let at = (5 * 32 + 20) * 4;
    assert_eq!(&fb[at..at + 4], &[0, 0, 255, 255]);
    // Tile 1 background green elsewhere.
    let at = (6 * 32 + 21) * 4;
    assert_eq!(&fb[at..at + 4], &[0, 255, 0, 255]);
}

#[test]
fn hextile_foreground_not_carried_over_colored_tile() {
    // RFC 6143 §7.7.4: the foreground may NOT be carried over if the
    // previous tile had the SubrectsColored bit set. A tile that then uses
    // the foreground without specifying it is invalid — must Err, never
    // silently paint with a stale colour.
    let (listener, port) = bind();
    serve_once(listener, |s| {
        handshake_none(s, 8, 48, 16, "hexfgbad");
        let mut msg = rect_header(0, 0, 48, 16, 5);
        // Tile 0: bg red, fg blue, one fg subrect.
        msg.push(2 | 4 | 8);
        msg.extend_from_slice(&[255, 0, 0, 255]);
        msg.extend_from_slice(&[0, 0, 255, 255]);
        msg.push(1);
        msg.push(0);
        msg.push(0);
        // Tile 1: bg green, colored subrect (yellow) — invalidates fg.
        msg.push(2 | 8 | 16);
        msg.extend_from_slice(&[0, 255, 0, 255]);
        msg.push(1);
        msg.extend_from_slice(&[255, 255, 0, 255]);
        msg.push(0);
        msg.push(0);
        // Tile 2: bg blue, subrect WITHOUT fg/colored bits — fg is gone.
        msg.push(2 | 8);
        msg.extend_from_slice(&[0, 0, 255, 255]);
        msg.push(1);
        msg.push(0);
        msg.push(0);
        write_all(s, &update_header(1));
        write_all(s, &msg);
    });
    let mut session = connect_ok(port);
    let err = loop {
        match session.poll(Duration::from_millis(50)) {
            Ok(Some(_)) => continue,
            Ok(None) => continue,
            Err(e) => break e,
        }
    };
    assert!(matches!(err, Error::Protocol(_)), "got: {err}");
}

#[test]
fn zrle_palette_rle_long_palette() {
    // Palette RLE with a 100-entry palette (subencoding 128+100=228):
    // the "long palette" case with 7-bit indices and run lengths.
    let (listener, port) = bind();
    serve_once(listener, |s| {
        handshake_none(s, 8, 16, 8, "zrlelongpal");
        let mut tile = vec![228u8]; // RLE + palette size 100
        for i in 0..100u32 {
            // CPIXEL (3-byte, low mode): R = i, G = B = 0.
            tile.push(i as u8);
            tile.push(0);
            tile.push(0);
        }
        // Run 1: palette[5], length 10 (1 + 9).
        tile.push(0x80 | 5);
        tile.push(9);
        // Run 2: palette[7], single (plain index byte).
        tile.push(7);
        // Run 3: palette[0], remaining 117 pixels (128 - 10 - 1).
        tile.push(0x80);
        tile.push(116);
        write_all(s, &update_header(1));
        write_all(s, &zrle_rect(0, 0, 16, 8, &tile));
    });
    let mut session = connect_ok(port);
    let _ = poll_until(&mut session, |e| matches!(e, Event::Frame(_)), 3000);
    let fb = session.framebuffer();
    for x in 0..10 {
        let at = x * 4;
        assert_eq!(&fb[at..at + 4], &[5, 0, 0, 255], "pixel {x}");
    }
    let at = 10 * 4;
    assert_eq!(&fb[at..at + 4], &[7, 0, 0, 255]);
    for x in 11..128 {
        let at = x * 4;
        assert_eq!(&fb[at..at + 4], &[0, 0, 0, 255], "pixel {x}");
    }
}

// ---------------------------------------------------------------------------
// Hostile input
// ---------------------------------------------------------------------------

#[test]
fn rect_outside_screen_is_error_not_panic() {
    let (listener, port) = bind();
    serve_once(listener, |s| {
        handshake_none(s, 8, 8, 8, "oob");
        write_all(s, &update_header(1));
        write_all(s, &raw_rect(6, 6, 8, 8, &vec![0; 8 * 8 * 4]));
    });
    let mut session = connect_ok(port);
    let err = loop {
        match session.poll(Duration::from_millis(50)) {
            Ok(Some(_)) => continue,
            Ok(None) => continue,
            Err(e) => break e,
        }
    };
    assert!(matches!(err, Error::Protocol(_)), "got: {err}");
}

#[test]
fn copyrect_source_outside_screen_is_error() {
    let (listener, port) = bind();
    serve_once(listener, |s| {
        handshake_none(s, 8, 8, 8, "copyoob");
        write_all(s, &update_header(1));
        write_all(s, &copyrect_rect(0, 0, 4, 4, 100, 100));
    });
    let mut session = connect_ok(port);
    let err = loop {
        match session.poll(Duration::from_millis(50)) {
            Ok(Some(_)) => continue,
            Ok(None) => continue,
            Err(e) => break e,
        }
    };
    assert!(matches!(err, Error::Protocol(_)), "got: {err}");
}

#[test]
fn server_close_mid_rect_is_error_not_panic() {
    let (listener, port) = bind();
    serve_once(listener, |s| {
        handshake_none(s, 8, 64, 64, "eof");
        write_all(s, &update_header(1));
        // Rect header only, then the connection drops mid-payload.
        write_all(s, &rect_header(0, 0, 64, 64, 0));
        write_all(s, &[1, 2, 3]);
    });
    let mut session = connect_ok(port);
    let err = loop {
        match session.poll(Duration::from_millis(50)) {
            Ok(Some(_)) => continue,
            Ok(None) => continue,
            Err(e) => break e,
        }
    };
    assert!(matches!(err, Error::Disconnected), "got: {err}");
}

#[test]
fn framebuffer_over_max_pixels_rejected() {
    let (listener, port) = bind();
    serve_once(listener, |s| {
        // 4096x4096 = 16.7 Mpx > 16 Mpx default.
        write_all(s, &version_bytes(8));
        assert_eq!(read_client_version(s), "RFB 003.008\n");
        write_all(s, &[1, 1]);
        assert_eq!(read_exact(s, 1)[0], 1);
        write_all(s, &u32b(0));
        assert_eq!(read_exact(s, 1)[0], 1);
        write_all(s, &server_init(4096, 4096, "huge"));
    });
    let err = Session::connect(&test_cfg(port)).unwrap_err();
    assert!(matches!(err, Error::LimitExceeded(_)), "got: {err}");
}

#[test]
fn framebuffer_over_configured_max_pixels_rejected() {
    let (listener, port) = bind();
    serve_once(listener, |s| {
        write_all(s, &version_bytes(8));
        let _ = read_client_version(s);
        write_all(s, &[1, 1]);
        let _ = read_exact(s, 1);
        write_all(s, &u32b(0));
        let _ = read_exact(s, 1);
        write_all(s, &server_init(64, 64, "medium"));
    });
    let mut cfg = test_cfg(port);
    cfg.max_pixels = 1024; // 64x64 = 4096 > 1024
    let err = Session::connect(&cfg).unwrap_err();
    assert!(matches!(err, Error::LimitExceeded(_)), "got: {err}");
}

#[test]
fn desktop_size_over_max_pixels_rejected() {
    let (listener, port) = bind();
    serve_once(listener, |s| {
        handshake_none(s, 8, 8, 8, "grow");
        write_all(s, &update_header(1));
        // 4096x4096 exceeds the default 16 Mpx limit.
        write_all(s, &rect_header(0, 0, 4096, 4096, -223));
    });
    let mut session = connect_ok(port);
    let err = loop {
        match session.poll(Duration::from_millis(50)) {
            Ok(Some(_)) => continue,
            Ok(None) => continue,
            Err(e) => break e,
        }
    };
    assert!(matches!(err, Error::LimitExceeded(_)), "got: {err}");
}

#[test]
fn hextile_subrect_outside_tile_is_error() {
    let (listener, port) = bind();
    serve_once(listener, |s| {
        handshake_none(s, 8, 16, 16, "hexbad");
        let mut msg = rect_header(0, 0, 16, 16, 5);
        msg.push(2 | 8); // BG + subrects
        msg.extend_from_slice(&[0, 0, 0, 255]); // bg
        msg.push(1); // one subrect
        msg.push(14 << 4); // x=14, y=0
        msg.push((4 - 1) << 4); // w=4 -> 14+4 > 16
        write_all(s, &update_header(1));
        write_all(s, &msg);
    });
    let mut session = connect_ok(port);
    let err = loop {
        match session.poll(Duration::from_millis(50)) {
            Ok(Some(_)) => continue,
            Ok(None) => continue,
            Err(e) => break e,
        }
    };
    assert!(matches!(err, Error::Protocol(_)), "got: {err}");
}

#[test]
fn zrle_palette_index_out_of_range_is_error() {
    let (listener, port) = bind();
    serve_once(listener, |s| {
        handshake_none(s, 8, 16, 16, "zrleidx");
        // Palette size 2 (indices 0/1) but a packed pixel of 3.
        let mut tile = vec![2u8]; // palette size 2 -> 1-bit indices
        tile.extend_from_slice(&[1, 1, 1]);
        tile.extend_from_slice(&[2, 2, 2]);
        tile.push(0b0000_0011); // second pixel index = 3 -> invalid
        write_all(s, &update_header(1));
        write_all(s, &zrle_rect(0, 0, 16, 16, &tile));
    });
    let mut session = connect_ok(port);
    let err = loop {
        match session.poll(Duration::from_millis(50)) {
            Ok(Some(_)) => continue,
            Ok(None) => continue,
            Err(e) => break e,
        }
    };
    assert!(matches!(err, Error::Protocol(_)), "got: {err}");
}

#[test]
fn unknown_encoding_is_error() {
    let (listener, port) = bind();
    serve_once(listener, |s| {
        handshake_none(s, 8, 8, 8, "unknownenc");
        write_all(s, &update_header(1));
        write_all(s, &rect_header(0, 0, 4, 4, 999));
    });
    let mut session = connect_ok(port);
    let err = loop {
        match session.poll(Duration::from_millis(50)) {
            Ok(Some(_)) => continue,
            Ok(None) => continue,
            Err(e) => break e,
        }
    };
    assert!(matches!(err, Error::Protocol(_)), "got: {err}");
}

#[test]
fn unknown_message_type_is_error() {
    let (listener, port) = bind();
    serve_once(listener, |s| {
        handshake_none(s, 8, 8, 8, "unknownmsg");
        write_all(s, &[0x7F, 0, 0, 0]);
    });
    let mut session = connect_ok(port);
    let err = loop {
        match session.poll(Duration::from_millis(50)) {
            Ok(Some(_)) => continue,
            Ok(None) => continue,
            Err(e) => break e,
        }
    };
    assert!(matches!(err, Error::Protocol(_)), "got: {err}");
}

#[test]
fn oversized_clipboard_is_limit_error() {
    let (listener, port) = bind();
    serve_once(listener, |s| {
        handshake_none(s, 8, 8, 8, "bigcut");
        write_all(s, &[3, 0, 0, 0]);
        write_all(s, &u32b(9 * 1024 * 1024)); // 9 MiB > 8 MiB cap
    });
    let mut session = connect_ok(port);
    let err = loop {
        match session.poll(Duration::from_millis(50)) {
            Ok(Some(_)) => continue,
            Ok(None) => continue,
            Err(e) => break e,
        }
    };
    assert!(matches!(err, Error::LimitExceeded(_)), "got: {err}");
}

#[test]
fn rre_subrectangle_flood_is_error() {
    // A hostile RRE rect claiming millions of full-rect subrectangles:
    // the fill *work* is bounded, so the client errors quickly instead of
    // burning CPU for hours (each subrect costs ~12 wire bytes but would
    // otherwise cost a full rectangle of fill work).
    //
    // 512×512 (not 1024×1024): the fill cap still triggers after ~65
    // full-rect subrects — the DoS semantics are identical — but the
    // debug-build fill work stays ~4× smaller, so the 5 s bound below is
    // robust under parallel test load (1024² needed ~67 Mpx of fill and
    // flaked at ~5 s on a loaded machine).
    let (listener, port) = bind();
    let w = 512u16;
    let h = 512u16;
    std::thread::spawn(move || {
        if let Ok((mut s, _)) = listener.accept() {
            let _ = s.set_nodelay(true);
            handshake_none(&mut s, 8, w, h, "rreflood");
            let mut msg = rect_header(0, 0, w, h, 2);
            msg.extend_from_slice(&u32b(1_000_000)); // subrect count
            msg.extend_from_slice(&[1, 2, 3, 255]); // background
                                                    // 200 full-rect subrectangles, then hold the connection open.
            for _ in 0..200 {
                msg.extend_from_slice(&[9, 9, 9, 255]);
                msg.extend_from_slice(&u16b(0)); // x
                msg.extend_from_slice(&u16b(0)); // y
                msg.extend_from_slice(&u16b(w));
                msg.extend_from_slice(&u16b(h));
            }
            write_all(&mut s, &update_header(1));
            let _ = s.write_all(&msg);
            std::thread::sleep(Duration::from_secs(5));
            let _ = s.shutdown(std::net::Shutdown::Both);
        }
    });
    let mut session = connect_ok(port);
    let start = std::time::Instant::now();
    let err = loop {
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "RRE flood not bounded"
        );
        match session.poll(Duration::from_millis(50)) {
            Ok(Some(_)) => continue,
            Ok(None) => continue,
            Err(e) => break e,
        }
    };
    assert!(matches!(err, Error::Protocol(_)), "got: {err}");
    assert!(
        start.elapsed() < Duration::from_secs(5),
        "flood error took too long: {:?}",
        start.elapsed()
    );
}

#[test]
fn dripping_server_large_read_times_out() {
    // A server that dribbles one payload byte at a time (slower than the
    // idle timeout per byte, but inside it overall) must not keep a single
    // large read alive forever: each in-flight read is bounded by
    // idle_timeout from its start.
    let (listener, port) = bind();
    let w = 128u16;
    let h = 128u16;
    std::thread::spawn(move || {
        if let Ok((mut s, _)) = listener.accept() {
            let _ = s.set_nodelay(true);
            handshake_none(&mut s, 8, w, h, "drip");
            write_all(&mut s, &update_header(1));
            write_all(&mut s, &rect_header(0, 0, w, h, 0));
            // One payload byte every 100 ms for 2 s (idle timeout is 500 ms).
            let one = [7u8; 1];
            for _ in 0..20 {
                if s.write_all(&one).is_err() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            let _ = s.shutdown(std::net::Shutdown::Both);
        }
    });
    let mut cfg = test_cfg(port);
    cfg.idle_timeout = Duration::from_millis(500);
    let mut session = Session::connect(&cfg).unwrap();
    let start = std::time::Instant::now();
    let err = loop {
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "drip read never ended"
        );
        match session.poll(Duration::from_millis(50)) {
            Ok(Some(_)) => continue,
            Ok(None) => continue,
            Err(e) => break e,
        }
    };
    assert!(matches!(err, Error::IdleTimeout), "got: {err}");
}

#[test]
fn update_budget_cuts_off_huge_transfer() {
    let (listener, port) = bind();
    // Server streams ~200 raw full-screen rects (≈150 MiB) — the client
    // must abort with LimitExceeded at 128 MiB without consuming it all.
    std::thread::spawn(move || {
        if let Ok((mut s, _)) = listener.accept() {
            let _ = s.set_nodelay(true);
            handshake_none(&mut s, 8, 800, 600, "budget");
            write_all(&mut s, &update_header(200));
            let rect = rect_header(0, 0, 800, 600, 0);
            for _ in 0..200 {
                if s.write_all(&rect).is_err() {
                    break; // client aborted, as expected
                }
                // Stream this rect's exact pixel bytes (800*600*4).
                let need = 800usize * 600 * 4;
                let big = vec![7u8; 1024 * 1024];
                if s.write_all(&big).is_err() {
                    break;
                }
                let rest = vec![7u8; need - big.len()];
                if s.write_all(&rest).is_err() {
                    break;
                }
            }
            let _ = s.shutdown(std::net::Shutdown::Both);
        }
    });
    let mut session = connect_ok(port);
    let start = std::time::Instant::now();
    let err = loop {
        if start.elapsed() > Duration::from_secs(60) {
            panic!("budget error never surfaced");
        }
        match session.poll(Duration::from_millis(100)) {
            Ok(Some(_)) => continue,
            Ok(None) => continue,
            Err(e) => break e,
        }
    };
    assert!(matches!(err, Error::LimitExceeded(_)), "got: {err}");
    println!("budget test took {:?}", start.elapsed());
}
