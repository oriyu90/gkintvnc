//! Session-level behaviour: idle timeout on outstanding update requests,
//! client-to-server messages (keysym / pointer / clipboard / release), and
//! ServerCutText delivery.

mod common;

use common::*;
use rfb_protocol::{Error, Event, Session};
use std::net::TcpStream;
use std::time::Duration;

/// Collect everything the server receives after the handshake until EOF.
fn drain_received(s: &mut TcpStream) -> Vec<u8> {
    let mut buf = Vec::new();
    let _ = s.set_read_timeout(Some(Duration::from_secs(3)));
    let mut chunk = [0u8; 4096];
    loop {
        match s.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
            Err(_) => break,
        }
    }
    buf
}

use std::io::Read;

#[test]
fn server_cut_text_reaches_client() {
    let (listener, port) = bind();
    serve_once(listener, |s| {
        handshake_none(s, 8, 8, 8, "cut");
        // ServerCutText: type, pad3, len, payload (ISO 8859-1).
        let text = b"hello w";
        write_all(s, &[3, 0, 0, 0]);
        write_all(s, &u32b(text.len() as u32));
        write_all(s, text);
        // Latin-1 byte 0xE9 (invalid UTF-8 alone) -> 'é' via fallback.
        write_all(s, &[3, 0, 0, 0]);
        write_all(s, &u32b(2));
        write_all(s, &[0x61, 0xE9]);
        // UTF-8 Japanese (what macOS/x11vnc actually send) -> exact text.
        let jp = "こんにちは世界";
        write_all(s, &[3, 0, 0, 0]);
        write_all(s, &u32b(jp.len() as u32));
        write_all(s, jp.as_bytes());
        // x11vnc's Latin-1 wire conversion: non-Latin-1 chars arrive as
        // literal \uXXXX escapes -> must be unescaped to the real text.
        let esc =
            "\\u30ea\\u30af\\u30a8\\u30b9\\u30c8\\u306e\\u8a73\\u7d30\\u30c6\\u30b9\\u30c8ABC";
        write_all(s, &[3, 0, 0, 0]);
        write_all(s, &u32b(esc.len() as u32));
        write_all(s, esc.as_bytes());
        // Surrogate pair escape (emoji) + a malformed escape left literal.
        let misc = "\\uD83D\\uDE00 \\uZZZZ \\u12";
        write_all(s, &[3, 0, 0, 0]);
        write_all(s, &u32b(misc.len() as u32));
        write_all(s, misc.as_bytes());
    });
    let mut session = Session::connect(&test_cfg(port)).unwrap();
    let ev = poll_until(&mut session, |e| matches!(e, Event::ClipboardText(_)), 3000).unwrap();
    assert_eq!(ev, Event::ClipboardText("hello w".to_string()));
    let ev = poll_until(&mut session, |e| matches!(e, Event::ClipboardText(_)), 3000).unwrap();
    assert_eq!(ev, Event::ClipboardText("a\u{e9}".to_string()));
    let ev = poll_until(&mut session, |e| matches!(e, Event::ClipboardText(_)), 3000).unwrap();
    assert_eq!(ev, Event::ClipboardText("こんにちは世界".to_string()));
    let ev = poll_until(&mut session, |e| matches!(e, Event::ClipboardText(_)), 3000).unwrap();
    assert_eq!(
        ev,
        Event::ClipboardText("リクエストの詳細テストABC".to_string())
    );
    let ev = poll_until(&mut session, |e| matches!(e, Event::ClipboardText(_)), 3000).unwrap();
    assert_eq!(
        ev,
        Event::ClipboardText("\u{1f600} \\uZZZZ \\u12".to_string())
    );
}

#[test]
fn awaiting_update_tracks_outstanding_request() {
    // Pacing hook for the app net thread: after connect a full update is
    // outstanding; once its single rect is consumed it clears; a new
    // request (incremental or full) arms it again.
    let (listener, port) = bind();
    let w = 8u16;
    let h = 8u16;
    let px = pattern(w, h, 0x5a);
    let p2 = px.clone();
    serve_once_holding(listener, Duration::from_secs(4), move |s| {
        handshake_none(s, 8, w, h, "awaiting");
        write_all(s, &update_header(1));
        write_all(s, &raw_rect(0, 0, w, h, &p2));
    });
    let mut session = Session::connect(&test_cfg(port)).unwrap();
    assert!(
        session.awaiting_update(),
        "initial full request must be outstanding"
    );
    let _ = poll_until(&mut session, |e| matches!(e, Event::Frame(_)), 3000).unwrap();
    assert!(
        !session.awaiting_update(),
        "consumed update must clear the flag"
    );
    session.request_update(true, 0, 0, w, h);
    assert!(
        session.awaiting_update(),
        "new request must re-arm the flag"
    );
}

#[test]
fn bell_reaches_client() {
    let (listener, port) = bind();
    serve_once(listener, |s| {
        handshake_none(s, 8, 8, 8, "bell");
        write_all(s, &[2]);
        write_all(s, &[2]);
    });
    let mut session = Session::connect(&test_cfg(port)).unwrap();
    assert!(poll_until(&mut session, |e| matches!(e, Event::Bell), 3000).is_some());
    assert!(poll_until(&mut session, |e| matches!(e, Event::Bell), 3000).is_some());
}

#[test]
fn idle_timeout_fires_without_data() {
    let (listener, port) = bind();
    serve_once_holding(listener, Duration::from_secs(5), |s| {
        handshake_none(s, 8, 8, 8, "silent");
        // Nothing else: the outstanding initial update request must trip
        // the idle timeout.
    });
    let mut cfg = test_cfg(port);
    cfg.idle_timeout = Duration::from_millis(300);
    let mut session = Session::connect(&cfg).unwrap();
    let start = std::time::Instant::now();
    let err = loop {
        match session.poll(Duration::from_millis(50)) {
            Ok(Some(_)) => continue,
            Ok(None) => continue,
            Err(e) => break e,
        }
    };
    assert!(matches!(err, Error::IdleTimeout), "got: {err}");
    let elapsed = start.elapsed();
    assert!(
        elapsed >= Duration::from_millis(280),
        "too early: {elapsed:?}"
    );
    assert!(elapsed < Duration::from_secs(5), "too late: {elapsed:?}");
}

#[test]
fn idle_timeout_does_not_fire_when_feedings_data() {
    let (listener, port) = bind();
    serve_once(listener, |s| {
        handshake_none(s, 8, 8, 8, "alive");
        // Keep sending bells; no update ever completes, but data flows.
        for _ in 0..40 {
            write_all(s, &[2]);
            std::thread::sleep(Duration::from_millis(30));
        }
    });
    let mut cfg = test_cfg(port);
    cfg.idle_timeout = Duration::from_millis(300);
    let mut session = Session::connect(&cfg).unwrap();
    // ~1.2 s of bells with a 300 ms idle timeout: must NOT time out.
    for _ in 0..10 {
        match session.poll(Duration::from_millis(50)) {
            Ok(Some(Event::Bell)) | Ok(None) => {}
            other => panic!("unexpected: {other:?}"),
        }
    }
}

#[test]
fn keysym_pointer_clipboard_reach_server() {
    let (listener, port) = bind();
    serve_once(listener, |s| {
        handshake_none(s, 8, 8, 8, "inputs");
        let bytes = drain_received(s);
        // KeyEvent press 'A' (keysym 0x41): [4, 1, 0, 0, 0,0,0,0x41]
        // KeyEvent release: [4, 0, 0, 0, 0,0,0,0x41]
        // PointerEvent: [5, buttons, x(2), y(2)]
        // ClientCutText: [6, 0,0,0, len, ...]
        assert!(
            bytes.windows(8).any(|w| w == [4, 1, 0, 0, 0, 0, 0, 0x41]),
            "press: {bytes:02x?}"
        );
        assert!(
            bytes.windows(8).any(|w| w == [4, 0, 0, 0, 0, 0, 0, 0x41]),
            "release: {bytes:02x?}"
        );
        assert!(
            bytes.windows(6).any(|w| w == [5, 7, 0, 10, 0, 20]),
            "pointer: {bytes:02x?}"
        );
        assert!(
            bytes
                .windows(9)
                .any(|w| w == [6, 0, 0, 0, 0, 0, 0, 3, b'a']),
            "cut: {bytes:02x?}"
        );
    });
    let mut session = Session::connect(&test_cfg(port)).unwrap();
    session.send_keysym(0x41, true);
    session.send_pointer(10, 20, 7);
    session.send_clipboard("abc");
    session.send_keysym(0x41, false);
    std::thread::sleep(Duration::from_millis(150));
}

#[test]
fn pointer_event_is_exactly_six_bytes_big_endian() {
    // Regression: send_pointer used to emit a stray zero byte after the
    // button mask (7 bytes total), shifting the server's input stream and
    // turning the next bytes into bogus message types (e.g. 44). The server
    // thread is joined so an assertion failure actually fails the test.
    let (listener, port) = bind();
    let server = std::thread::spawn(move || {
        let (mut s, _) = listener.accept().unwrap();
        let _ = s.set_nodelay(true);
        handshake_none(&mut s, 8, 8, 8, "ptrbytes");
        let msg = read_exact(&mut s, 6);
        let _ = s.set_read_timeout(Some(Duration::from_millis(500)));
        let mut extra = [0u8; 1];
        let extra_res = s.read(&mut extra);
        (msg, extra_res)
    });
    let mut session = Session::connect(&test_cfg(port)).unwrap();
    session.send_pointer(0x1234, 0xABCD, 7);
    drop(session); // close so the server's trailing-byte read observes EOF
    let (msg, extra_res) = server.join().expect("server thread must not panic");
    assert_eq!(
        msg,
        vec![5, 7, 0x12, 0x34, 0xAB, 0xCD],
        "PointerEvent must be 6 bytes: type, mask, x(u16 BE), y(u16 BE)"
    );
    // No seventh byte may follow: EOF, never a stray byte.
    match extra_res {
        Ok(n) => assert_eq!(n, 0, "unexpected trailing byte after PointerEvent"),
        Err(e)
            if matches!(
                e.kind(),
                std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
            ) => {}
        Err(e) => panic!("unexpected read error: {e}"),
    }
}

#[test]
fn release_all_inputs_sends_keyups_and_button_release() {
    let (listener, port) = bind();
    serve_once(listener, |s| {
        handshake_none(s, 8, 8, 8, "release");
        let bytes = drain_received(s);
        // Two pressed keys released + pointer button released.
        assert!(
            bytes.windows(8).any(|w| w == [4, 0, 0, 0, 0, 0, 0, 0x41]),
            "{bytes:02x?}"
        );
        assert!(
            bytes.windows(8).any(|w| w == [4, 0, 0, 0, 0, 0, 0, 0xFF]),
            "{bytes:02x?}"
        );
        assert!(
            bytes.windows(6).any(|w| w == [5, 0, 0, 10, 0, 20]),
            "pointer release: {bytes:02x?}"
        );
    });
    let mut session = Session::connect(&test_cfg(port)).unwrap();
    session.send_keysym(0x41, true);
    session.send_keysym(0xFF, true);
    session.send_pointer(10, 20, 1);
    session.release_all_inputs();
    std::thread::sleep(Duration::from_millis(150));
}

#[test]
fn send_clipboard_sends_utf8() {
    let (listener, port) = bind();
    serve_once(listener, |s| {
        handshake_none(s, 8, 8, 8, "clip");
        let bytes = drain_received(s);
        // "aé€" as UTF-8: 'a', C3 A9, E2 82 AC (6 bytes). Old Latin-1 made '?'.
        let needle = [6u8, 0, 0, 0, 0, 0, 0, 6, b'a', 0xC3, 0xA9, 0xE2, 0x82, 0xAC];
        assert!(
            bytes.windows(needle.len()).any(|w| w == needle),
            "clipboard bytes: {bytes:02x?}"
        );
        // Japanese text goes out as intact UTF-8, never '?'.
        let jp = "日本語テスト";
        let mut needle = vec![6u8, 0, 0, 0];
        needle.extend_from_slice(&(jp.len() as u32).to_be_bytes());
        needle.extend_from_slice(jp.as_bytes());
        assert!(
            bytes.windows(needle.len()).any(|w| w == needle.as_slice()),
            "clipboard bytes: {bytes:02x?}"
        );
    });
    let mut session = Session::connect(&test_cfg(port)).unwrap();
    session.send_clipboard("a\u{e9}\u{20ac}");
    session.send_clipboard("日本語テスト");
    std::thread::sleep(Duration::from_millis(150));
}

#[test]
fn poll_timeout_returns_none_quickly() {
    let (listener, port) = bind();
    serve_once_holding(listener, Duration::from_secs(5), |s| {
        handshake_none(s, 8, 8, 8, "quick");
        // No data at all, but the connection stays open.
    });
    let mut session = Session::connect(&test_cfg(port)).unwrap();
    let start = std::time::Instant::now();
    let r = session.poll(Duration::from_millis(80));
    assert!(matches!(r, Ok(None)), "got {r:?}");
    let elapsed = start.elapsed();
    assert!(
        elapsed >= Duration::from_millis(75),
        "returned too early: {elapsed:?}"
    );
    assert!(
        elapsed < Duration::from_millis(500),
        "blocked too long: {elapsed:?}"
    );
}

#[test]
fn colour_map_entries_are_skipped() {
    let (listener, port) = bind();
    serve_once(listener, |s| {
        handshake_none(s, 8, 8, 8, "cmap");
        // SetColourMapEntries: type, pad, first, count, entries*6.
        write_all(s, &[1, 0]);
        write_all(s, &u16b(0));
        write_all(s, &u16b(4));
        write_all(s, &[0u8; 4 * 6]);
        write_all(s, &[2]); // Bell proves we resynchronised
    });
    let mut session = Session::connect(&test_cfg(port)).unwrap();
    assert!(poll_until(&mut session, |e| matches!(e, Event::Bell), 3000).is_some());
}

#[test]
fn multiple_rects_reported_in_order() {
    let (listener, port) = bind();
    serve_once(listener, |s| {
        handshake_none(s, 8, 32, 8, "order");
        write_all(s, &update_header(3));
        write_all(s, &raw_rect(0, 0, 8, 8, &[1u8, 0, 0, 255].repeat(8 * 8)));
        write_all(s, &raw_rect(8, 0, 8, 8, &[2u8, 0, 0, 255].repeat(8 * 8)));
        write_all(s, &raw_rect(16, 0, 8, 8, &[3u8, 0, 0, 255].repeat(8 * 8)));
    });
    let mut session = Session::connect(&test_cfg(port)).unwrap();
    let mut xs = Vec::new();
    for _ in 0..3 {
        let ev = poll_until(&mut session, |e| matches!(e, Event::Frame(_)), 3000).unwrap();
        if let Event::Frame(r) = ev {
            xs.push(r.x);
        }
    }
    assert_eq!(xs, vec![0, 8, 16]);
}

#[test]
fn two_updates_in_sequence() {
    let (listener, port) = bind();
    serve_once(listener, |s| {
        handshake_none(s, 8, 8, 8, "seq");
        write_all(s, &update_header(1));
        write_all(s, &raw_rect(0, 0, 8, 8, &[1u8, 1, 1, 255].repeat(8 * 8)));
        std::thread::sleep(Duration::from_millis(30));
        write_all(s, &update_header(1));
        write_all(s, &raw_rect(0, 0, 8, 8, &[2u8, 2, 2, 255].repeat(8 * 8)));
    });
    let mut session = Session::connect(&test_cfg(port)).unwrap();
    let _ = poll_until(&mut session, |e| matches!(e, Event::Frame(_)), 3000);
    let _ = poll_until(&mut session, |e| matches!(e, Event::Frame(_)), 3000);
    assert_eq!(&session.framebuffer()[0..4], &[2, 2, 2, 255]);
}

#[test]
fn idle_incremental_request_does_not_time_out() {
    // An idle-but-alive server: full update delivered, then an incremental
    // request that the server legitimately never answers (nothing changed).
    // The session must stay up — timing this out would drop every idle
    // desktop after idle_timeout.
    let (listener, port) = bind();
    let w = 16u16;
    let h = 8u16;
    let px = pattern(w, h, 0x77);
    let p2 = px.clone();
    serve_once_holding(listener, Duration::from_secs(4), move |s| {
        handshake_none(s, 8, w, h, "idlealive");
        write_all(s, &update_header(1));
        write_all(s, &raw_rect(0, 0, w, h, &p2));
        // Then silence forever (well, for the hold duration).
    });
    let mut cfg = test_cfg(port);
    cfg.idle_timeout = Duration::from_millis(400);
    let mut session = Session::connect(&cfg).unwrap();
    let _ = poll_until(&mut session, |e| matches!(e, Event::Frame(_)), 3000);
    // Incremental request — servers do not answer this on an idle desktop.
    session.request_update(true, 0, 0, w, h);
    let start = std::time::Instant::now();
    while start.elapsed() < Duration::from_millis(1300) {
        // 3+ idle timeouts must pass without an error.
        match session.poll(Duration::from_millis(50)) {
            Ok(Some(_)) | Ok(None) => {}
            Err(e) => panic!("idle incremental request must not time out, got: {e}"),
        }
    }
}

#[test]
fn idle_timeout_refires_after_new_full_request() {
    // The exemption is scoped to incremental requests: a fresh *full*
    // request re-arms the idle timer.
    let (listener, port) = bind();
    let w = 16u16;
    let h = 8u16;
    let px = pattern(w, h, 0x31);
    let p2 = px.clone();
    serve_once_holding(listener, Duration::from_secs(4), move |s| {
        handshake_none(s, 8, w, h, "refire");
        write_all(s, &update_header(1));
        write_all(s, &raw_rect(0, 0, w, h, &p2));
    });
    let mut cfg = test_cfg(port);
    cfg.idle_timeout = Duration::from_millis(400);
    let mut session = Session::connect(&cfg).unwrap();
    let _ = poll_until(&mut session, |e| matches!(e, Event::Frame(_)), 3000);
    session.request_update(true, 0, 0, w, h); // incremental: no timer
    session.request_update(false, 0, 0, w, h); // full: timer re-armed
    let start = std::time::Instant::now();
    let err = loop {
        assert!(start.elapsed() < Duration::from_secs(3), "no idle timeout");
        match session.poll(Duration::from_millis(50)) {
            Ok(Some(_)) | Ok(None) => {}
            Err(e) => break e,
        }
    };
    assert!(matches!(err, Error::IdleTimeout), "got: {err}");
    assert!(start.elapsed() >= Duration::from_millis(350));
}

#[test]
fn bell_storm_does_not_exhaust_header_budget() {
    // More than 64 KiB of Bell messages between updates must not trip the
    // inter-message header budget (each message starts fresh).
    let (listener, port) = bind();
    let w = 8u16;
    let h = 8u16;
    let px = pattern(w, h, 0x91);
    let p2 = px.clone();
    std::thread::spawn(move || {
        if let Ok((mut s, _)) = listener.accept() {
            let _ = s.set_nodelay(true);
            handshake_none(&mut s, 8, w, h, "bells");
            // 70 000 single-byte Bell messages (> 64 KiB total).
            write_all(&mut s, &vec![2u8; 70_000]);
            write_all(&mut s, &update_header(1));
            write_all(&mut s, &raw_rect(0, 0, w, h, &p2));
            let _ = s.shutdown(std::net::Shutdown::Both);
        }
    });
    let mut session = Session::connect(&test_cfg(port)).unwrap();
    let mut bells = 0usize;
    let mut frames = 0usize;
    let start = std::time::Instant::now();
    loop {
        assert!(
            start.elapsed() < Duration::from_secs(30),
            "bell storm stalled"
        );
        match session.poll(Duration::from_millis(100)) {
            Ok(Some(Event::Bell)) => bells += 1,
            Ok(Some(Event::Frame(_))) => {
                frames += 1;
                break;
            }
            Ok(Some(_)) | Ok(None) => {}
            Err(e) => panic!("bell storm must not error, got: {e}"),
        }
    }
    assert_eq!(bells, 70_000, "every bell must be delivered");
    assert_eq!(frames, 1);
}

#[test]
fn session_outlives_server_close_with_clean_error() {
    let (listener, port) = bind();
    serve_once(listener, |s| {
        handshake_none(s, 8, 8, 8, "gone");
        // Handshake only, then close.
    });
    let mut session = Session::connect(&test_cfg(port)).unwrap();
    // The initial update request is outstanding but the server is gone.
    let err = loop {
        match session.poll(Duration::from_millis(50)) {
            Ok(Some(_)) => continue,
            Ok(None) => continue,
            Err(e) => break e,
        }
    };
    // Either an immediate EOF or the idle timeout, both are clean errors.
    assert!(
        matches!(err, Error::Disconnected | Error::IdleTimeout),
        "got: {err}"
    );
}
