//! Mock RFB server helpers for integration tests.
//!
//! Each test binds a `TcpListener` on 127.0.0.1:0, hands it to a server
//! thread and points the client at the resolved port. Everything runs over
//! real sockets and the real protocol.

#![allow(dead_code)]

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::time::Duration;

use rfb_protocol::{Config, Session};

/// The pixel format the client requests (32bpp little endian RGBA8888).
pub const PF_RGBA: [u8; 16] = [32, 24, 0, 1, 0, 255, 0, 255, 0, 255, 0, 8, 16, 0, 0, 0];

/// Client config with short timeouts suitable for tests.
pub fn test_cfg(port: u16) -> Config {
    Config {
        host: "127.0.0.1".to_string(),
        port,
        password: None,
        connect_timeout: Duration::from_secs(3),
        idle_timeout: Duration::from_secs(2),
        max_pixels: 16_000_000,
    }
}

pub fn test_cfg_with_password(port: u16, password: &str) -> Config {
    Config {
        password: Some(password.to_string()),
        ..test_cfg(port)
    }
}

/// Bind a listener and return it together with its address.
pub fn bind() -> (TcpListener, u16) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    (listener, port)
}

/// Serve exactly one connection with `f`, in the background.
pub fn serve_once(listener: TcpListener, f: impl FnOnce(&mut TcpStream) + Send + 'static) {
    std::thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let _ = stream.set_nodelay(true);
            f(&mut stream);
            let _ = stream.shutdown(std::net::Shutdown::Both);
        }
    });
}

/// Like [`serve_once`], but keeps the connection open for `hold` after the
/// callback returns (for idle-timeout tests where the server must stay
/// connected but silent).
pub fn serve_once_holding(
    listener: TcpListener,
    hold: Duration,
    f: impl FnOnce(&mut TcpStream) + Send + 'static,
) {
    std::thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let _ = stream.set_nodelay(true);
            f(&mut stream);
            std::thread::sleep(hold);
            let _ = stream.shutdown(std::net::Shutdown::Both);
        }
    });
}

// ---------------------------------------------------------------------------
// Byte helpers
// ---------------------------------------------------------------------------

pub fn write_all(s: &mut TcpStream, bytes: &[u8]) {
    s.write_all(bytes).unwrap();
}

pub fn read_exact(s: &mut TcpStream, n: usize) -> Vec<u8> {
    let mut buf = vec![0u8; n];
    s.read_exact(&mut buf).unwrap();
    buf
}

pub fn read_client_version(s: &mut TcpStream) -> String {
    String::from_utf8(read_exact(s, 12)).unwrap()
}

/// "RFB 003.00X\n"
pub fn version_bytes(minor: u8) -> [u8; 12] {
    let mut v = *b"RFB 003.00X\n";
    v[10] = b'0' + minor;
    v
}

pub fn u32b(v: u32) -> [u8; 4] {
    v.to_be_bytes()
}

pub fn u16b(v: u16) -> [u8; 2] {
    v.to_be_bytes()
}

/// ServerInit message for the given size, desktop name and pixel format.
pub fn server_init(w: u16, h: u16, name: &str) -> Vec<u8> {
    let mut v = Vec::new();
    v.extend_from_slice(&u16b(w));
    v.extend_from_slice(&u16b(h));
    v.extend_from_slice(&PF_RGBA);
    v.extend_from_slice(&u32b(name.len() as u32));
    v.extend_from_slice(name.as_bytes());
    v
}

/// FramebufferUpdate header for `nrects` rectangles.
pub fn update_header(nrects: u16) -> Vec<u8> {
    let mut v = vec![0u8, 0]; // type 0 + padding
    v.extend_from_slice(&u16b(nrects));
    v
}

/// Rectangle header (x, y, w, h, encoding).
pub fn rect_header(x: u16, y: u16, w: u16, h: u16, encoding: i32) -> Vec<u8> {
    let mut v = Vec::new();
    v.extend_from_slice(&u16b(x));
    v.extend_from_slice(&u16b(y));
    v.extend_from_slice(&u16b(w));
    v.extend_from_slice(&u16b(h));
    v.extend_from_slice(&encoding.to_be_bytes());
    v
}

/// Raw-encoded rectangle payload: header + RGBA pixels (already in the
/// client's requested 32bpp RGBA byte order).
pub fn raw_rect(x: u16, y: u16, w: u16, h: u16, rgba: &[u8]) -> Vec<u8> {
    assert_eq!(rgba.len(), w as usize * h as usize * 4);
    let mut v = rect_header(x, y, w, h, 0);
    v.extend_from_slice(rgba);
    v
}

/// CopyRect-encoded rectangle.
pub fn copyrect_rect(x: u16, y: u16, w: u16, h: u16, sx: u16, sy: u16) -> Vec<u8> {
    let mut v = rect_header(x, y, w, h, 1);
    v.extend_from_slice(&u16b(sx));
    v.extend_from_slice(&u16b(sy));
    v
}

/// Compress with a fresh zlib stream (ZRLE rectangles, Tight payloads).
pub fn zlib_compress(data: &[u8]) -> Vec<u8> {
    use flate2::write::ZlibEncoder;
    use flate2::Compression;
    let mut e = ZlibEncoder::new(Vec::new(), Compression::default());
    e.write_all(data).unwrap();
    e.finish().unwrap()
}

/// ZRLE-encoded rectangle: length prefix + zlib data.
pub fn zrle_rect(x: u16, y: u16, w: u16, h: u16, tile_data: &[u8]) -> Vec<u8> {
    let compressed = zlib_compress(tile_data);
    let mut v = rect_header(x, y, w, h, 16);
    v.extend_from_slice(&u32b(compressed.len() as u32));
    v.extend_from_slice(&compressed);
    v
}

/// ClientCutText from the client, for server-side assertions.
pub fn client_cut_text(text: &str) -> Vec<u8> {
    let mut v = vec![6, 0, 0, 0];
    v.extend_from_slice(&u32b(text.len() as u32));
    v.extend_from_slice(text.as_bytes());
    v
}

/// Read and verify the client's SetPixelFormat message.
pub fn expect_set_pixel_format(s: &mut TcpStream) {
    let msg = read_exact(s, 20);
    assert_eq!(msg[0], 0, "SetPixelFormat type");
    assert_eq!(&msg[4..20], &PF_RGBA, "client must request 32bpp RGBA8888");
}

/// Read and verify the client's SetEncodings message (returns encodings).
pub fn expect_set_encodings(s: &mut TcpStream) -> Vec<i32> {
    let head = read_exact(s, 4);
    assert_eq!(head[0], 2, "SetEncodings type");
    let n = u16::from_be_bytes([head[2], head[3]]) as usize;
    let body = read_exact(s, n * 4);
    (0..n)
        .map(|i| {
            i32::from_be_bytes([
                body[i * 4],
                body[i * 4 + 1],
                body[i * 4 + 2],
                body[i * 4 + 3],
            ])
        })
        .collect()
}

/// Read the client's first FramebufferUpdateRequest.
pub fn expect_update_request(s: &mut TcpStream) -> (bool, u16, u16, u16, u16) {
    let msg = read_exact(s, 10);
    assert_eq!(msg[0], 3, "FramebufferUpdateRequest type");
    let x = u16::from_be_bytes([msg[2], msg[3]]);
    let y = u16::from_be_bytes([msg[4], msg[5]]);
    let w = u16::from_be_bytes([msg[6], msg[7]]);
    let h = u16::from_be_bytes([msg[8], msg[9]]);
    (msg[1] == 1, x, y, w, h)
}

// ---------------------------------------------------------------------------
// Handshake variants
// ---------------------------------------------------------------------------

/// Run the security handshake + ServerInit for security type None.
/// Returns after the client has been fully initialised (ServerInit sent).
pub fn handshake_none(s: &mut TcpStream, minor: u8, w: u16, h: u16, name: &str) {
    write_all(s, &version_bytes(minor));
    assert_eq!(read_client_version(s), format!("RFB 003.00{minor}\n"));
    match minor {
        3 => write_all(s, &u32b(1)),
        _ => {
            write_all(s, &[1, 1]); // one type: None
            let choice = read_exact(s, 1);
            assert_eq!(choice[0], 1);
            if minor == 8 {
                write_all(s, &u32b(0)); // SecurityResult OK
            }
        }
    }
    let init = read_exact(s, 1);
    assert_eq!(init[0], 1, "ClientInit shared=true");
    write_all(s, &server_init(w, h, name));
    expect_set_pixel_format(s);
    expect_set_encodings(s);
    let (incremental, x, y, rw, rh) = expect_update_request(s);
    assert!(!incremental, "first update request must be non-incremental");
    assert_eq!((x, y, rw, rh), (0, 0, w, h));
}

/// VNC authentication handshake; `accept=false` sends a failure result.
/// Returns the client's 16-byte response for verification.
pub fn handshake_vnc(
    s: &mut TcpStream,
    minor: u8,
    password: &str,
    accept: bool,
    w: u16,
    h: u16,
    name: &str,
) -> Vec<u8> {
    write_all(s, &version_bytes(minor));
    assert_eq!(read_client_version(s), format!("RFB 003.00{minor}\n"));
    let challenge: [u8; 16] = std::array::from_fn(|i| (i as u8).wrapping_mul(17).wrapping_add(3));
    match minor {
        3 => write_all(s, &u32b(2)),
        _ => {
            write_all(s, &[1, 2]); // one type: VNC auth
            let choice = read_exact(s, 1);
            assert_eq!(choice[0], 2);
        }
    }
    write_all(s, &challenge);
    let response = read_exact(s, 16);
    let expected = rfb_protocol::vnc_auth_response(password.as_bytes(), &challenge);
    assert_eq!(response, expected, "client VNC auth response must match");
    if accept {
        write_all(s, &u32b(0));
        if minor == 3 {
            // 3.3 failure would close; success proceeds without reason.
        }
    } else {
        write_all(s, &u32b(1));
        if minor == 8 {
            let reason = b"wrong password";
            write_all(s, &u32b(reason.len() as u32));
            write_all(s, reason);
        }
        // Server closes the connection after the failure (handled by
        // callers that want to assert the error).
        return response;
    }
    let init = read_exact(s, 1);
    assert_eq!(init[0], 1);
    write_all(s, &server_init(w, h, name));
    expect_set_pixel_format(s);
    expect_set_encodings(s);
    expect_update_request(s);
    response
}

/// Poll until an event matching `pred` arrives or `max` polls pass.
pub fn poll_until(
    session: &mut Session,
    pred: impl Fn(&rfb_protocol::Event) -> bool,
    max_ms: u128,
) -> Option<rfb_protocol::Event> {
    let start = std::time::Instant::now();
    loop {
        if start.elapsed().as_millis() > max_ms {
            return None;
        }
        match session.poll(Duration::from_millis(20)) {
            Ok(Some(ev)) if pred(&ev) => return Some(ev),
            Ok(Some(_)) => continue,
            Ok(None) => continue,
            Err(e) => panic!("unexpected poll error: {e}"),
        }
    }
}

/// Build a simple deterministic RGBA pattern for a w*h framebuffer.
pub fn pattern(w: u16, h: u16, salt: u8) -> Vec<u8> {
    let mut v = Vec::with_capacity(w as usize * h as usize * 4);
    for y in 0..h {
        for x in 0..w {
            v.push(x as u8 ^ salt);
            v.push(y as u8 ^ salt);
            v.push(salt);
            v.push(255);
        }
    }
    v
}
