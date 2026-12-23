//! ReconnectingSession integration: disconnect detection, backoff, automatic
//! reconnection after a server restart on the same port, old-framebuffer
//! preservation and the full non-incremental resync.

mod common;

use common::*;
use rfb_protocol::{Event, ReconnectingSession};
use std::net::TcpListener;
use std::time::{Duration, Instant};

/// Drive the wrapper until `pred` matches, polling with a bounded timeout.
fn wait_for(
    session: &mut ReconnectingSession,
    fb: &mut [u8],
    pred: impl Fn(&Event) -> bool,
    max: Duration,
) -> Event {
    let start = Instant::now();
    loop {
        if start.elapsed() > max {
            panic!(
                "timeout waiting for event ({} ms)",
                start.elapsed().as_millis()
            );
        }
        match session.poll_rgba(Duration::from_millis(25), fb) {
            Ok(Some(ev)) if pred(&ev) => return ev,
            Ok(Some(_)) => continue,
            Ok(None) => continue,
            Err(e) => {
                // The failure that starts the reconnect cycle; keep polling.
                let _ = e;
            }
        }
    }
}

#[test]
fn reconnect_after_server_restart_preserves_and_resyncs() {
    let (listener, port) = bind();
    let w = 16u16;
    let h = 8u16;
    let frame_a = pattern(w, h, 0xA0);
    let frame_b = pattern(w, h, 0x3C);

    // Server "instance" 1: handshake + frame A, then drop the connection.
    let frame_a2 = frame_a.clone();
    let (w2, h2) = (w, h);
    serve_once(listener.try_clone().unwrap(), move |s| {
        handshake_none(s, 8, w2, h2, "restart");
        write_all(s, &update_header(1));
        write_all(s, &raw_rect(0, 0, w2, h2, &frame_a2));
        // Server crash: connection closed right away.
    });

    let cfg = test_cfg(port);
    let mut session = ReconnectingSession::connect(&cfg).unwrap();
    assert_eq!(session.framebuffer_size(), (w as u32, h as u32));

    let mut fb = vec![0u8; w as usize * h as usize * 4];
    let fb = &mut fb[..];

    // 1. First connection delivers frame A.
    let ev = wait_for(
        &mut session,
        fb,
        |e| matches!(e, Event::Frame(_)),
        Duration::from_secs(5),
    );
    assert!(matches!(ev, Event::Frame(_)));
    assert_eq!(fb, &frame_a[..], "frame A must be in the caller buffer");

    // 2. Server is gone: poll until the failure surfaces, then the wrapper
    //    reports Disconnected (queued after the Err) and schedules a retry.
    let mut saw_err = false;
    let start = Instant::now();
    let disconnected = loop {
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "no disconnect surfaced"
        );
        match session.poll_rgba(Duration::from_millis(25), fb) {
            Err(_) => saw_err = true,
            Ok(Some(Event::Disconnected { .. })) => break true,
            Ok(Some(_)) => {}
            Ok(None) => {}
        }
        if start.elapsed() > Duration::from_secs(5) && !saw_err {
            panic!("neither Err nor Disconnected happened");
        }
        if saw_err && start.elapsed() > Duration::from_secs(8) {
            panic!("Err happened but no Disconnected event followed");
        }
    };
    assert!(disconnected);
    assert!(!session.is_connected());
    // The old framebuffer content stays in the caller's buffer untouched.
    assert_eq!(
        fb,
        &frame_a[..],
        "old frame must be kept while disconnected"
    );

    // 3. Server "restarts" on the SAME port (the listener was never
    //    dropped): serve frame B with a different name.
    let frame_b2 = frame_b.clone();
    serve_once(listener.try_clone().unwrap(), move |s| {
        handshake_none(s, 8, w, h, "restart-2");
        write_all(s, &update_header(1));
        write_all(s, &raw_rect(0, 0, w, h, &frame_b2));
    });

    // 4. The wrapper reconnects (backoff ~0.5 s) and emits Connected.
    let ev = wait_for(
        &mut session,
        fb,
        |e| matches!(e, Event::Connected { .. }),
        Duration::from_secs(10),
    );
    match ev {
        Event::Connected {
            width,
            height,
            name,
        } => {
            assert_eq!((width, height), (w as u32, h as u32));
            assert_eq!(name, "restart-2");
        }
        other => panic!("{other:?}"),
    }
    assert!(session.is_connected());

    // 5. Full resync: frame B overwrites the old content.
    let ev = wait_for(
        &mut session,
        fb,
        |e| matches!(e, Event::Frame(_)),
        Duration::from_secs(5),
    );
    assert!(matches!(ev, Event::Frame(_)));
    assert_eq!(fb, &frame_b[..], "frame B must replace the old frame");
}

#[test]
fn reconnect_backoff_events_are_emitted() {
    let (listener, port) = bind();
    serve_once_holding(listener, Duration::from_secs(6), |s| {
        // Accepts and initialises, then stays silent.
        handshake_none(s, 8, 8, 8, "backoff");
    });
    // Force a fast idle timeout so the connection dies quickly.
    let mut cfg = test_cfg(port);
    cfg.idle_timeout = Duration::from_millis(200);

    let mut session = ReconnectingSession::connect(&cfg).unwrap();
    let mut fb = vec![0u8; 8 * 8 * 4];

    // Wait for the failure (Err) — the wrapper switches to disconnected.
    let start = Instant::now();
    loop {
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "no error surfaced"
        );
        match session.poll_rgba(Duration::from_millis(25), &mut fb) {
            Err(_) => break,
            Ok(Some(Event::Disconnected { .. })) => break,
            _ => continue,
        }
    }
    // Consume the queued Disconnected event.
    let ev = session
        .poll_rgba(Duration::from_millis(25), &mut fb)
        .unwrap();
    assert!(matches!(ev, Some(Event::Disconnected { .. })), "got {ev:?}");
    // Then the queued first ReconnectWait (R11): attempt 1 (the upcoming
    // first retry) with exactly next_backoff(1) — no off-by-one, and the
    // initial wait is reported instead of staying silent.
    let start = Instant::now();
    let ev = loop {
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "no ReconnectWait"
        );
        match session
            .poll_rgba(Duration::from_millis(25), &mut fb)
            .unwrap()
        {
            Some(Event::ReconnectWait { attempt, delay }) => {
                assert_eq!(attempt, 1, "first wait must report upcoming retry #1");
                assert_eq!(delay, rfb_protocol::next_backoff(1));
                break delay;
            }
            Some(other) => panic!("unexpected {other:?}"),
            None => continue,
        }
    };
    let _ = ev;
}

#[test]
fn wrapper_survives_poll_after_reconnect_wait_without_busy_errors() {
    let (listener, port) = bind();
    serve_once_holding(listener, Duration::from_secs(4), |s| {
        handshake_none(s, 8, 8, 8, "quiet");
    });
    let mut cfg = test_cfg(port);
    cfg.idle_timeout = Duration::from_millis(200);
    cfg.connect_timeout = Duration::from_millis(100);

    let mut session = ReconnectingSession::connect(&cfg).unwrap();
    let mut fb = vec![0u8; 8 * 8 * 4];
    let mut saw_wait = false;
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(3) {
        match session.poll_rgba(Duration::from_millis(20), &mut fb) {
            Ok(Some(Event::ReconnectWait { .. })) => {
                saw_wait = true;
                // Poll again immediately: no error, quick return.
                let t0 = Instant::now();
                let r = session.poll_rgba(Duration::from_millis(20), &mut fb);
                assert!(r.is_ok());
                assert!(
                    t0.elapsed() < Duration::from_millis(400),
                    "must not block long"
                );
                break;
            }
            _ => continue,
        }
    }
    assert!(
        saw_wait,
        "ReconnectWait must be emitted while the server is gone"
    );
}

#[test]
fn server_name_and_size_survive_disconnect() {
    let (listener, port) = bind();
    serve_once(listener, |s| {
        handshake_none(s, 8, 24, 12, "meta");
    });
    let cfg = test_cfg(port);
    let mut session = ReconnectingSession::connect(&cfg).unwrap();
    assert_eq!(session.server_name(), "meta");
    assert_eq!(session.framebuffer_size(), (24, 12));
    let mut fb = vec![0u8; 24 * 12 * 4];
    // Wait for the disconnect cycle to complete.
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(8) {
        match session.poll_rgba(Duration::from_millis(25), &mut fb) {
            Ok(Some(Event::Disconnected { .. })) => break,
            Err(_) | Ok(Some(_)) | Ok(None) => continue,
        }
    }
    // Metadata is kept while disconnected so the UI can keep rendering.
    assert_eq!(session.framebuffer_size(), (24, 12));
    assert_eq!(session.server_name(), "meta");
}

/// A compile-time guard: the wrapper is Send (net thread moves it around).
#[test]
fn wrapper_is_send() {
    fn assert_send<T: Send>() {}
    assert_send::<ReconnectingSession>();
}

/// Keep the listener type referenced so the unused import stays justified.
#[allow(dead_code)]
fn _listener_type(_: &TcpListener) {}
