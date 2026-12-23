//! Truncation fuzz: for every supported encoding, a representative
//! handshake + update stream is truncated at **every byte offset**; the
//! client must then always terminate with an `Err` (the server closing
//! guarantees it) — never panic, never hang, never abort.
//!
//! Runs in debug mode, so integer overflow / bounds bugs would surface as
//! panics (test failures) rather than silent wraps.

use std::io::Write;
use std::net::TcpListener;
use std::time::{Duration, Instant};

use rfb_protocol::{Config, Session};

/// The pixel format the client requests (32bpp little endian RGBA8888).
const PF_RGBA: [u8; 16] = [32, 24, 0, 1, 0, 255, 0, 255, 0, 255, 0, 8, 16, 0, 0, 0];

fn test_cfg(port: u16) -> Config {
    Config {
        host: "127.0.0.1".to_string(),
        port,
        password: None,
        connect_timeout: Duration::from_secs(2),
        idle_timeout: Duration::from_millis(300),
        max_pixels: 16_000_000,
    }
}

fn bind() -> (TcpListener, u16) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    (listener, port)
}

/// Serve exactly the given bytes on one connection, then close.
fn serve_bytes(listener: TcpListener, bytes: Vec<u8>) {
    std::thread::spawn(move || {
        if let Ok((mut s, _)) = listener.accept() {
            let _ = s.set_nodelay(true);
            let _ = s.write_all(&bytes);
            let _ = s.shutdown(std::net::Shutdown::Both);
        }
    });
}

fn u16b(v: u16) -> [u8; 2] {
    v.to_be_bytes()
}

fn u32b(v: u32) -> [u8; 4] {
    v.to_be_bytes()
}

/// Server half of a 3.8 / security-None handshake + ServerInit. The client
/// side writes (choice, ClientInit, SetPixelFormat, SetEncodings, update
/// request) are ignored — on truncated streams they may even fail, which
/// is a legitimate `Err` outcome.
fn handshake_and_server_init(w: u16, h: u16, name: &str) -> Vec<u8> {
    let mut v = Vec::new();
    v.extend_from_slice(b"RFB 003.008\n");
    v.extend_from_slice(&[1, 1]); // one security type: None
    v.extend_from_slice(&u32b(0)); // SecurityResult OK
    v.extend_from_slice(&u16b(w));
    v.extend_from_slice(&u16b(h));
    v.extend_from_slice(&PF_RGBA);
    v.extend_from_slice(&u32b(name.len() as u32));
    v.extend_from_slice(name.as_bytes());
    v
}

fn update_header(nrects: u16) -> Vec<u8> {
    let mut v = vec![0u8, 0];
    v.extend_from_slice(&u16b(nrects));
    v
}

fn rect_header(x: u16, y: u16, w: u16, h: u16, encoding: i32) -> Vec<u8> {
    let mut v = Vec::new();
    v.extend_from_slice(&u16b(x));
    v.extend_from_slice(&u16b(y));
    v.extend_from_slice(&u16b(w));
    v.extend_from_slice(&u16b(h));
    v.extend_from_slice(&encoding.to_be_bytes());
    v
}

fn zlib_compress(data: &[u8]) -> Vec<u8> {
    use flate2::write::ZlibEncoder;
    use flate2::Compression;
    let mut e = ZlibEncoder::new(Vec::new(), Compression::default());
    e.write_all(data).unwrap();
    e.finish().unwrap()
}

/// Drive one truncation: server sends `stream[..i]` then closes; the client
/// must reach an `Err` within the wall-clock guard. Panics anywhere in the
/// client fail the test (debug overflow/bounds checks included).
fn fuzz_truncate(label: &str, stream: &[u8]) -> usize {
    let mut count = 0usize;
    for i in 0..=stream.len() {
        let (listener, port) = bind();
        serve_bytes(listener, stream[..i].to_vec());
        let cfg = test_cfg(port);
        match Session::connect(&cfg) {
            Err(_) => count += 1,
            Ok(mut session) => {
                let start = Instant::now();
                let mut got_err = false;
                while start.elapsed() < Duration::from_secs(3) {
                    match session.poll(Duration::from_millis(50)) {
                        Ok(Some(_)) | Ok(None) => {}
                        Err(_) => {
                            got_err = true;
                            break;
                        }
                    }
                }
                assert!(
                    got_err,
                    "{label}: truncation at byte {i}/{} hung (no Err within 3 s)",
                    stream.len()
                );
                count += 1;
            }
        }
    }
    count
}

#[test]
fn truncate_every_byte_offset_raw() {
    let w = 8u16;
    let h = 8u16;
    let mut stream = handshake_and_server_init(w, h, "f");
    stream.extend_from_slice(&update_header(1));
    stream.extend_from_slice(&rect_header(0, 0, w, h, 0));
    stream.extend_from_slice(&vec![0xABu8; w as usize * h as usize * 4]);
    let n = fuzz_truncate("raw", &stream);
    assert_eq!(n, stream.len() + 1);
    println!("raw: {n} truncation offsets");
}

#[test]
fn truncate_every_byte_offset_copyrect() {
    let mut stream = handshake_and_server_init(8, 8, "f");
    stream.extend_from_slice(&update_header(1));
    stream.extend_from_slice(&rect_header(2, 2, 4, 4, 1));
    stream.extend_from_slice(&u16b(0));
    stream.extend_from_slice(&u16b(0));
    let n = fuzz_truncate("copyrect", &stream);
    assert_eq!(n, stream.len() + 1);
    println!("copyrect: {n} truncation offsets");
}

#[test]
fn truncate_every_byte_offset_rre() {
    let mut stream = handshake_and_server_init(8, 8, "f");
    stream.extend_from_slice(&update_header(1));
    stream.extend_from_slice(&rect_header(0, 0, 8, 8, 2));
    stream.extend_from_slice(&u32b(2)); // two subrects
    stream.extend_from_slice(&[10, 20, 30, 255]); // background
    stream.extend_from_slice(&[200, 100, 50, 255]); // subrect 1 colour
    stream.extend_from_slice(&u16b(1));
    stream.extend_from_slice(&u16b(1));
    stream.extend_from_slice(&u16b(3));
    stream.extend_from_slice(&u16b(2));
    stream.extend_from_slice(&[1, 2, 3, 255]); // subrect 2 colour
    stream.extend_from_slice(&u16b(4));
    stream.extend_from_slice(&u16b(4));
    stream.extend_from_slice(&u16b(2));
    stream.extend_from_slice(&u16b(2));
    let n = fuzz_truncate("rre", &stream);
    assert_eq!(n, stream.len() + 1);
    println!("rre: {n} truncation offsets");
}

#[test]
fn truncate_every_byte_offset_hextile() {
    // 24x8 rect: tile (0,0) 16x8 with bg/fg/subrects, tile (16,0) 8x8 raw.
    let mut stream = handshake_and_server_init(24, 8, "f");
    stream.extend_from_slice(&update_header(1));
    stream.extend_from_slice(&rect_header(0, 0, 24, 8, 5));
    // Tile 0: BG|FG|SUBRECTS
    stream.push(2 | 4 | 8);
    stream.extend_from_slice(&[255, 0, 0, 255]);
    stream.extend_from_slice(&[0, 0, 255, 255]);
    stream.push(1); // one subrect
    stream.push((1 << 4) | 2);
    stream.push(0);
    // Tile 1: RAW 8x8
    stream.push(1);
    stream.extend_from_slice(&vec![0x5Au8; 8 * 8 * 4]);
    let n = fuzz_truncate("hextile", &stream);
    assert_eq!(n, stream.len() + 1);
    println!("hextile: {n} truncation offsets");
}

#[test]
fn truncate_every_byte_offset_zrle() {
    // Solid tile (palette size 1) through zlib.
    let mut stream = handshake_and_server_init(16, 16, "f");
    let tiles = vec![1u8, 9, 8, 7];
    let compressed = zlib_compress(&tiles);
    stream.extend_from_slice(&update_header(1));
    stream.extend_from_slice(&rect_header(0, 0, 16, 16, 16));
    stream.extend_from_slice(&u32b(compressed.len() as u32));
    stream.extend_from_slice(&compressed);
    let n = fuzz_truncate("zrle-solid", &stream);
    assert_eq!(n, stream.len() + 1);
    println!("zrle-solid: {n} truncation offsets");

    // Packed palette tile (4 colours, 2-bit indices, 16x8) followed by a
    // plain-RLE tile (16x8, one run) — two ZRLE tiles in one rect.
    let mut stream = handshake_and_server_init(32, 8, "f");
    let mut tiles = Vec::new();
    // Tile 0: packed palette (subencoding 4), 8 rows of 16 px (2-bit each).
    let mut t0 = vec![4u8];
    t0.extend_from_slice(&[10, 0, 0]);
    t0.extend_from_slice(&[0, 20, 0]);
    t0.extend_from_slice(&[0, 0, 30]);
    t0.extend_from_slice(&[40, 40, 40]);
    for _ in 0..8 {
        let mut byte = 0u8;
        for col in 0..16 {
            byte = (byte << 2) | (col % 4) as u8;
            if col % 4 == 3 {
                t0.push(byte);
            }
        }
    }
    // Tile 1: plain RLE (subencoding 128): one run of all 128 pixels.
    let t1 = vec![128u8, 1, 2, 3, 127];
    tiles.extend_from_slice(&t0);
    tiles.extend_from_slice(&t1);
    let compressed = zlib_compress(&tiles);
    stream.extend_from_slice(&update_header(1));
    stream.extend_from_slice(&rect_header(0, 0, 32, 8, 16));
    stream.extend_from_slice(&u32b(compressed.len() as u32));
    stream.extend_from_slice(&compressed);
    let n = fuzz_truncate("zrle-palette-rle", &stream);
    assert_eq!(n, stream.len() + 1);
    println!("zrle-palette-rle: {n} truncation offsets");
}

#[test]
fn truncate_every_byte_offset_tight() {
    // Inline (uncompressed, dataSize < 12) basic rect: 1x2.
    let mut stream = handshake_and_server_init(8, 8, "f");
    stream.extend_from_slice(&update_header(1));
    stream.extend_from_slice(&rect_header(0, 0, 1, 2, 7));
    stream.push(0x00); // basic, stream 0, no filter
    stream.extend_from_slice(&[10, 20, 30, 40, 50, 60]);
    let n = fuzz_truncate("tight-inline", &stream);
    assert_eq!(n, stream.len() + 1);
    println!("tight-inline: {n} truncation offsets");

    // zlib-compressed basic rect: 4x4 (dataSize 48 >= 12).
    let mut stream = handshake_and_server_init(8, 8, "f");
    let mut raw = Vec::new();
    for i in 0..4 * 4 {
        raw.extend_from_slice(&[i as u8, i as u8 + 7, 200]);
    }
    let compressed = zlib_compress(&raw);
    stream.extend_from_slice(&update_header(1));
    stream.extend_from_slice(&rect_header(0, 0, 4, 4, 7));
    stream.push(0x00);
    stream.push(compressed.len() as u8); // compact length (< 128)
    stream.extend_from_slice(&compressed);
    let n = fuzz_truncate("tight-zlib", &stream);
    assert_eq!(n, stream.len() + 1);
    println!("tight-zlib: {n} truncation offsets");

    // Palette-filtered rect (2 colours, 1-bit indices, inline).
    let mut stream = handshake_and_server_init(8, 8, "f");
    stream.extend_from_slice(&update_header(1));
    stream.extend_from_slice(&rect_header(0, 0, 8, 8, 7));
    stream.push(0x40); // explicit filter + stream 0
    stream.push(1); // palette filter
    stream.push(1); // palSize-1 = 1 -> 2 entries
    stream.extend_from_slice(&[255, 0, 0]);
    stream.extend_from_slice(&[0, 0, 255]);
    // 8 index bytes (8 < 12 -> inline)
    for row in 0..8 {
        stream.push(if row < 4 { 0b1010_1010 } else { 0 });
    }
    let n = fuzz_truncate("tight-palette", &stream);
    assert_eq!(n, stream.len() + 1);
    println!("tight-palette: {n} truncation offsets");
}

#[test]
fn truncate_handshake_only() {
    // A stream that ends inside the handshake (no update at all).
    let full = handshake_and_server_init(8, 8, "name");
    let n = fuzz_truncate("handshake", &full);
    assert_eq!(n, full.len() + 1);
    println!("handshake: {n} truncation offsets");
}
