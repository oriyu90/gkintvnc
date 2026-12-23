//! Memory/leak check: repeated connect → frame → disconnect cycles must
//! not grow RSS linearly (per-connection buffers, zlib streams, sockets).
//! Also pins the backoff schedule values used by the reconnect wrapper.

mod common;

use common::*;
use rfb_protocol::{Event, Session};
use std::time::Duration;

/// Resident set size in KiB from /proc/self/statm (Linux).
fn rss_kib() -> u64 {
    let s = std::fs::read_to_string("/proc/self/statm").expect("read statm");
    let mut it = s.split_whitespace();
    let _total_pages: u64 = it.next().unwrap().parse().unwrap();
    let resident_pages: u64 = it.next().unwrap().parse().unwrap();
    resident_pages * 4 // 4 KiB pages
}

/// One full cycle: connect, receive one frame, drop the session.
fn cycle(port: u16) {
    let mut session = Session::connect(&test_cfg(port)).unwrap();
    let _ = poll_until(&mut session, |e| matches!(e, Event::Frame(_)), 3000);
    drop(session);
}

/// One full cycle with *many* rectangles per connection: connect, receive
/// 50 mixed rects (Raw / ZRLE / CopyRect — exercising every reusable
/// staging buffer), drop the session. Guards against per-connection leaks
/// in the session-owned scratch buffers and against scratch growth across
/// differently-shaped rects.
fn multi_rect_cycle(port: u16) {
    let mut session = Session::connect(&test_cfg(port)).unwrap();
    let mut frames = 0;
    let start = std::time::Instant::now();
    while frames < 50 {
        assert!(start.elapsed() < std::time::Duration::from_secs(5));
        match session.poll(std::time::Duration::from_millis(50)) {
            Ok(Some(Event::Frame(_))) => frames += 1,
            Ok(Some(_)) => {}
            Ok(None) => {}
            Err(e) => panic!("unexpected poll error after {frames} frames: {e}"),
        }
    }
    assert_eq!(frames, 50);
    drop(session);
}

/// Leak check in two sequential phases (one test, not two: two RSS
/// measuring tests running in parallel would pollute each other's window):
///
/// 1. 100 connect → one-raw-rect → drop cycles;
/// 2. 60 connect → 50 mixed rects → drop cycles.
///
/// Per-connection state (recv buffer, scratch, five zlib streams,
/// framebuffer) is dropped with the session; a real leak would add
/// megabytes over these counts, allocator noise stays well below the
/// 8 MiB bound.
#[test]
fn repeated_cycles_bound_rss_growth() {
    // ---- Phase 1: single-rect connections ------------------------------
    {
        let (listener, port) = bind();
        // Server: 130 connections, each a handshake + one raw rect, close.
        std::thread::spawn(move || {
            for _ in 0..130 {
                let Ok((mut s, _)) = listener.accept() else {
                    break;
                };
                let _ = s.set_nodelay(true);
                let w = 16u16;
                let h = 8u16;
                handshake_none(&mut s, 8, w, h, "leak");
                let px = pattern(w, h, 0x42);
                write_all(&mut s, &update_header(1));
                write_all(&mut s, &raw_rect(0, 0, w, h, &px));
                let _ = s.shutdown(std::net::Shutdown::Both);
            }
        });
        // Warm-up so allocator arenas / thread caches settle.
        for _ in 0..10 {
            cycle(port);
        }
        let before = rss_kib();
        for _ in 0..100 {
            cycle(port);
        }
        let after = rss_kib();
        let growth = after.saturating_sub(before);
        println!(
            "phase 1 (100 single-rect cycles): RSS {before} -> {after} KiB, growth = {growth} KiB"
        );
        assert!(
            growth < 8 * 1024,
            "RSS grew {growth} KiB over 100 connect cycles — possible leak"
        );
    }

    // ---- Phase 2: multi-rect connections --------------------------------
    {
        let (listener, port) = bind();
        // Server: 70 connections, each a handshake + one update with 50
        // mixed rects, then close.
        std::thread::spawn(move || {
            for _ in 0..70 {
                let Ok((mut s, _)) = listener.accept() else {
                    break;
                };
                let _ = s.set_nodelay(true);
                let px = pattern(8, 4, 0x42);
                let solid = vec![1u8, 9, 8, 7]; // ZRLE solid tile
                let mut msg = update_header(50);
                for i in 0..50 {
                    match i % 3 {
                        0 => msg.extend_from_slice(&raw_rect(0, 0, 8, 4, &px)),
                        1 => msg.extend_from_slice(&zrle_rect(0, 4, 8, 4, &solid)),
                        _ => msg.extend_from_slice(&copyrect_rect(8, 4, 8, 4, 0, 0)),
                    }
                }
                handshake_none(&mut s, 8, 16, 8, "leakmulti");
                write_all(&mut s, &msg);
                let _ = s.shutdown(std::net::Shutdown::Both);
            }
        });
        for _ in 0..10 {
            multi_rect_cycle(port);
        }
        let before = rss_kib();
        for _ in 0..60 {
            multi_rect_cycle(port);
        }
        let after = rss_kib();
        let growth = after.saturating_sub(before);
        println!(
            "phase 2 (60 multi-rect, 50 rects each): RSS {before} -> {after} KiB, growth = {growth} KiB"
        );
        assert!(
            growth < 8 * 1024,
            "RSS grew {growth} KiB over 60 multi-rect cycles — possible leak"
        );
    }
}

#[test]
fn backoff_schedule_values() {
    // 0.5 s base, doubling, 30 s cap, jitter ≤ base/8 (deterministic).
    let a1 = rfb_protocol::next_backoff(1);
    assert!(
        a1 >= Duration::from_millis(500) && a1 <= Duration::from_millis(563),
        "{a1:?}"
    );
    let a2 = rfb_protocol::next_backoff(2);
    assert!(
        a2 >= Duration::from_millis(1000) && a2 <= Duration::from_millis(1126),
        "{a2:?}"
    );
    let a7 = rfb_protocol::next_backoff(7);
    assert_eq!(
        a7,
        Duration::from_secs(30),
        "cap reached exactly at attempt 7"
    );
    for attempt in 7..=1000 {
        assert_eq!(rfb_protocol::next_backoff(attempt), Duration::from_secs(30));
    }
    // Print the full schedule for the debug report.
    for attempt in 1..=9 {
        println!(
            "next_backoff({attempt}) = {:?}",
            rfb_protocol::next_backoff(attempt)
        );
    }
}
