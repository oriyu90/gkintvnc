//! Allocation audit of the rectangle-decode hot path.
//!
//! A counting global allocator (enabled only during the measured window)
//! proves that decoding a steady stream of rectangles — Raw, ZRLE (solid /
//! packed-palette / raw tile), Tight (fill / inline / zlib / palette /
//! gradient), CopyRect (direct + staged), Hextile (subrect + raw tile) and
//! RRE — performs **zero heap allocations** once the reusable staging
//! buffers (`Session::scratch`) have reached their steady size.
//!
//! Deliberately excluded (both allocate by design, neither is in the
//! advertised hot path):
//! * `Event::Cursor` — the cursor pixels are an *owned* event payload.
//! * Tight JPEG — `jpeg-decoder`'s `decode()` returns an owned `Vec`
//!   (its public API); JPEG rects only arrive from non-compliant servers
//!   (the JPEG-quality pseudo-encoding is not advertised).
//!
//! This binary contains exactly one test, and the server thread is
//! allocation-free while writing (its bytes are built up front), so no
//! concurrent activity can pollute the count during the window.

mod common;

use common::*;
use rfb_protocol::{Event, Session};
use std::alloc::{GlobalAlloc, Layout, System};
use std::io::Write;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

static COUNTING: AtomicBool = AtomicBool::new(false);
static ALLOCS: AtomicUsize = AtomicUsize::new(0);

struct CountingAlloc;

unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if COUNTING.load(Ordering::Relaxed) {
            ALLOCS.fetch_add(1, Ordering::Relaxed);
        }
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOC: CountingAlloc = CountingAlloc;

const WARM_ROUNDS: usize = 20;
const MEASURE_ROUNDS: usize = 100;
const RECTS_PER_ROUND: usize = 14;

/// Append a Tight compact length (7+7+8 bit varint).
fn push_compact_length(msg: &mut Vec<u8>, clen: u32) {
    if clen < 128 {
        msg.push(clen as u8);
    } else if clen < 16384 {
        msg.push(0x80 | (clen & 0x7F) as u8);
        msg.push((clen >> 7) as u8);
    } else {
        msg.push(0x80 | (clen & 0x7F) as u8);
        msg.push(0x80 | ((clen >> 7) & 0x7F) as u8);
        msg.push((clen >> 14) as u8);
    }
}

/// One framebuffer update containing one rectangle of every hot-path
/// encoding (see the module docs). Framebuffer is 64×64.
fn build_round() -> Vec<u8> {
    let mut msg = update_header(RECTS_PER_ROUND as u16);

    // 1. Raw 8x4.
    let px = pattern(8, 4, 0x11);
    msg.extend_from_slice(&raw_rect(0, 0, 8, 4, &px));

    // 2. ZRLE solid tile 8x4 (mode 1: one palette entry).
    let solid = vec![1u8, 9, 8, 7];
    msg.extend_from_slice(&zrle_rect(0, 4, 8, 4, &solid));

    // 3. ZRLE packed-palette tile 16x8 (mode 4: 4 entries, 2-bit indices,
    //    distinct rows — also pins the F9 row-offset fix).
    let mut packed = vec![4u8];
    packed.extend_from_slice(&[10, 0, 0]);
    packed.extend_from_slice(&[0, 20, 0]);
    packed.extend_from_slice(&[0, 0, 30]);
    packed.extend_from_slice(&[40, 40, 40]);
    for row in 0..8u8 {
        let b = (row % 4).wrapping_mul(0x55);
        packed.extend_from_slice(&[b; 4]); // 16 px * 2 bits = 4 bytes
    }
    msg.extend_from_slice(&zrle_rect(0, 8, 16, 8, &packed));

    // 4. ZRLE raw tile 4x4 (mode 0: bare CPIXELs).
    let mut zraw = vec![0u8];
    for i in 0..16u8 {
        zraw.extend_from_slice(&[i ^ 0x33, i ^ 0x77, 0x55]);
    }
    msg.extend_from_slice(&zrle_rect(0, 16, 4, 4, &zraw));

    // 5. Tight fill 10x5.
    let mut tf = rect_header(20, 0, 10, 5, 7);
    tf.push(0x80); // fill
    tf.extend_from_slice(&[11, 22, 33]);
    msg.extend_from_slice(&tf);

    // 6. Tight basic inline 1x3 (dataSize 9 < 12).
    let mut ti = rect_header(20, 6, 1, 3, 7);
    ti.push(0x00);
    ti.extend_from_slice(&[10, 20, 30, 40, 50, 60, 70, 80, 90]);
    msg.extend_from_slice(&ti);

    // 7. Tight basic zlib 32x8 (dataSize 768 >= 12).
    let mut traw = Vec::new();
    for i in 0..32u32 * 8 {
        traw.extend_from_slice(&[i as u8, (i as u8).wrapping_add(100), 0x42]);
    }
    let comp = zlib_compress(&traw);
    let mut tz = rect_header(20, 10, 32, 8, 7);
    tz.push(0x00); // stream 0, no filter
    push_compact_length(&mut tz, comp.len() as u32);
    tz.extend_from_slice(&comp);
    msg.extend_from_slice(&tz);

    // 8. Tight palette 8x8 (2 entries, 1-bit indices, inline data).
    let mut tp = rect_header(0, 24, 8, 8, 7);
    tp.push(0x40); // filter flag, stream 0
    tp.push(1); // palette filter
    tp.push(1); // palSize - 1 => 2 entries
    tp.extend_from_slice(&[255, 0, 0]);
    tp.extend_from_slice(&[0, 0, 255]);
    for row in 0..8 {
        tp.push(if row < 4 { 0b1010_1010 } else { 0 });
    }
    msg.extend_from_slice(&tp);

    // 9. Tight gradient 8x4 (filter 2, zlib data).
    let grad_raw: Vec<u8> = (0..8 * 4 * 3).map(|i| (i * 7) as u8).collect();
    let gcomp = zlib_compress(&grad_raw);
    let mut tg = rect_header(0, 32, 8, 4, 7);
    tg.push(0x40);
    tg.push(2); // gradient filter
    push_compact_length(&mut tg, gcomp.len() as u32);
    tg.extend_from_slice(&gcomp);
    msg.extend_from_slice(&tg);

    // 10. CopyRect, non-overlapping (direct row-copy path).
    msg.extend_from_slice(&copyrect_rect(40, 24, 8, 4, 0, 40));

    // 11. CopyRect, overlapping (staged path).
    msg.extend_from_slice(&copyrect_rect(2, 40, 8, 4, 0, 40));

    // 12. Hextile 8x4: bg + fg + one subrect.
    let mut hx = rect_header(48, 32, 8, 4, 5);
    hx.push(0x0E); // BG | FG | SUBRECTS
    hx.extend_from_slice(&[1, 2, 3, 255]); // bg PIXEL
    hx.extend_from_slice(&[4, 5, 6, 255]); // fg PIXEL
    hx.push(1); // one subrect
    hx.push(0x11); // sx=1, sy=1
    hx.push(0x00); // 1x1
    msg.extend_from_slice(&hx);

    // 13. Hextile 8x4 raw tile.
    let mut hr = rect_header(48, 40, 8, 4, 5);
    hr.push(0x01); // RAW
    let hpx = pattern(8, 4, 0x99);
    hr.extend_from_slice(&hpx);
    msg.extend_from_slice(&hr);

    // 14. RRE 8x8 with two subrects.
    let mut rre = rect_header(56, 0, 8, 8, 2);
    rre.extend_from_slice(&u32b(2));
    rre.extend_from_slice(&[7, 7, 7, 255]); // background
    rre.extend_from_slice(&[1, 0, 0, 255]);
    rre.extend_from_slice(&u16b(0));
    rre.extend_from_slice(&u16b(0));
    rre.extend_from_slice(&u16b(4));
    rre.extend_from_slice(&u16b(4));
    rre.extend_from_slice(&[0, 1, 0, 255]);
    rre.extend_from_slice(&u16b(2));
    rre.extend_from_slice(&u16b(2));
    rre.extend_from_slice(&u16b(4));
    rre.extend_from_slice(&u16b(4));
    msg.extend_from_slice(&rre);

    msg
}

/// Decode exactly `want` Frame events (panics on protocol errors or
/// timeout), returning the frame count.
fn drain_frames(session: &mut Session, want: usize) -> usize {
    let mut frames = 0;
    let deadline = Instant::now() + Duration::from_secs(60);
    while frames < want {
        assert!(
            Instant::now() < deadline,
            "only {frames}/{want} frames decoded in time"
        );
        match session.poll(Duration::from_millis(100)) {
            Ok(Some(Event::Frame(_))) => frames += 1,
            Ok(Some(_)) => {}
            Ok(None) => {}
            Err(e) => panic!("poll error after {frames} frames: {e}"),
        }
    }
    frames
}

#[test]
fn steady_state_rect_decoding_allocates_nothing() {
    let (listener, port) = bind();
    // Server: handshake, then every round's bytes (built once, up front —
    // writing allocates nothing), then close.
    std::thread::spawn(move || {
        if let Ok((mut s, _)) = listener.accept() {
            let _ = s.set_nodelay(true);
            handshake_none(&mut s, 8, 64, 64, "alloc");
            let round = build_round();
            let mut stream = Vec::with_capacity(round.len() * (WARM_ROUNDS + MEASURE_ROUNDS));
            for _ in 0..(WARM_ROUNDS + MEASURE_ROUNDS) {
                stream.extend_from_slice(&round);
            }
            let _ = s.write_all(&stream);
            let _ = s.shutdown(std::net::Shutdown::Both);
        }
    });

    let mut session = Session::connect(&test_cfg(port)).unwrap();

    // Warm-up: every staging buffer reaches its steady size here (all
    // grow paths exhausted; identical shapes every round).
    let warm = drain_frames(&mut session, WARM_ROUNDS * RECTS_PER_ROUND);
    assert_eq!(warm, WARM_ROUNDS * RECTS_PER_ROUND);

    // Measured window: the server thread is write-blocked or finishing
    // (allocation-free either way); nothing else runs in this binary.
    COUNTING.store(true, Ordering::SeqCst);
    let before = ALLOCS.load(Ordering::SeqCst);
    let measured = drain_frames(&mut session, MEASURE_ROUNDS * RECTS_PER_ROUND);
    let after = ALLOCS.load(Ordering::SeqCst);
    COUNTING.store(false, Ordering::SeqCst);

    assert_eq!(measured, MEASURE_ROUNDS * RECTS_PER_ROUND);
    let allocs = after.saturating_sub(before);
    println!(
        "decode hot path: {MEASURE_ROUNDS} rounds x {RECTS_PER_ROUND} rects = {} rectangles, {} heap allocations during the window",
        MEASURE_ROUNDS * RECTS_PER_ROUND,
        allocs
    );
    assert_eq!(
        allocs, 0,
        "the decode hot path performed {allocs} heap allocation(s) in steady state"
    );
}
