//! Network thread driving the rfb-protocol `ReconnectingSession`.
//!
//! * Commands come in through an mpsc channel.
//! * Decoded frames go out through a **bounded (cap 2)** notification channel —
//!   if the UI lags, notifications are dropped, never queued up.
//! * The framebuffer itself lives in a **ping-pong double buffer**
//!   (`Arc<Mutex<PingPong>>`): the net thread polls *without* holding
//!   the ping-pong lock (holding it across the poll starved the UI's
//!   texture upload for 20 s+), then briefly locks to copy exactly the
//!   decoded rectangle's columns from the session framebuffer into the
//!   write slot, mark it dirty and flip (single copy, rectangle-only).
//!   Seeding the flipped slot copies only the rows the last update
//!   rewrote (`mark_rows` / `mark_full`), not the whole frame. The UI
//!   drains dirty rects and re-uploads only intersecting texture tiles.
//! * On disconnect the thread releases all inputs before reconnecting.

use std::sync::mpsc::{Receiver, Sender, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::rfb_link;

/// Half-open connection probe interval (DEBUG_REPORT R2): while connected,
/// if the server sends nothing for this long, the net thread issues a tiny
/// non-incremental `FramebufferUpdateRequest` (1×1 at 0,0). That re-arms
/// the protocol core's idle timer — a silently dead peer then trips
/// `IdleTimeout` within `idle_timeout` instead of hanging until the OS TCP
/// stack gives up (~15 min).
const IDLE_PING_INTERVAL: Duration = Duration::from_secs(60);

/// Consecutive authentication failures after which auto-reconnect gives up
/// (DEBUG_REPORT R4). The counter resets on success or on any non-auth
/// error; other failure kinds keep the normal backoff schedule.
const MAX_CONSECUTIVE_AUTH_FAILURES: u32 = 5;

/// Tracks consecutive auth failures across connect attempts.
#[derive(Default, Debug)]
struct AuthGuard {
    consecutive: u32,
}

impl AuthGuard {
    /// Record the outcome of one connect attempt (`None` = success).
    /// Returns `true` when auto-reconnect should give up.
    fn record(&mut self, err: Option<&rfb_link::Error>) -> bool {
        match err {
            Some(rfb_link::Error::AuthFailed(_)) => {
                self.consecutive = self.consecutive.saturating_add(1);
            }
            // Success or any other error kind: the counter starts over.
            _ => self.consecutive = 0,
        }
        self.consecutive >= MAX_CONSECUTIVE_AUTH_FAILURES
    }
}

/// `Duration` → milliseconds for the UI (fractional-second display, R10).
fn delay_to_ms(d: Duration) -> u64 {
    d.as_millis().try_into().unwrap_or(u64::MAX)
}

// ---------------------------------------------------------------------------
// Ping-pong framebuffer
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FrameMeta {
    pub width: u32,
    pub height: u32,
    /// Monotonic counter; the UI compares it to detect fresh frames.
    pub frame_no: u64,
}

/// What was written into a slot since it was last seeded/synced.
///
/// The protocol layer's `poll_rgba` writes only the rows of the decoded
/// rectangle into the caller's buffer (the whole buffer on the resize /
/// reconnect full copies). Seeding the inactive slot therefore only needs
/// the rows that actually changed — the old implementation copied the full
/// frame (`w*h*4` bytes) on *every* publish, one whole-frame memcpy per
/// rect batch on the net-thread hot path.
#[derive(Debug, Default, PartialEq)]
struct Written {
    /// Frame-row ranges rewritten since the slot was last synced.
    ranges: Vec<(u32, u32)>,
    /// Whole-slot rewrite or lost validity (resize wipe / full-frame
    /// copy): the next publish must reseed the sibling completely.
    full: bool,
}

/// Two alternating RGBA slots behind one mutex.
#[derive(Debug)]
pub struct PingPong {
    slots: [Vec<u8>; 2],
    meta: [FrameMeta; 2],
    /// Pixel dimensions of the content actually stored in each slot.
    /// Kept separate from `meta` because `set_meta` updates display
    /// metadata for both slots before any pixels of the new size exist.
    dims: [(u32, u32); 2],
    /// Slot the net thread writes next (the *other* one is the latest full).
    write_slot: usize,
    latest: Option<usize>,
    /// Global monotonic frame counter (shared by both slots).
    counter: u64,
    /// Per-slot record of what was written since the last sync — the
    /// seeding scope consumed by [`PingPong::publish`].
    written: [Written; 2],
    /// Cumulative bytes copied while seeding the inactive slot. Test /
    /// reporting hook pinning the dirty-row seeding improvement
    /// (see `pingpong_seed_copies_only_dirty_rows`).
    copied_bytes: u64,
    /// Rectangles (x, y, w, h) changed since the UI last drained them —
    /// drives tiled texture uploads (only intersecting tiles refresh).
    /// Accumulated under the same lock hold as the pixel copy + publish,
    /// so a drain can never observe a rect whose pixels are not yet in
    /// the latest slot. Capped: past the cap it collapses to `dirty_full`.
    dirty_rects: Vec<(u32, u32, u32, u32)>,
    /// Whole frame changed since the last drain (resize / full copy).
    dirty_full: bool,
}

impl PingPong {
    pub fn new() -> PingPong {
        PingPong {
            slots: [Vec::new(), Vec::new()],
            meta: [FrameMeta::default(); 2],
            dims: [(0, 0); 2],
            write_slot: 0,
            latest: None,
            counter: 0,
            written: [Written::default(), Written::default()],
            copied_bytes: 0,
            dirty_rects: Vec::new(),
            dirty_full: true, // nothing uploaded yet: first drain is full
        }
    }

    /// Prepare the write slot for dimensions `w`×`h` and return it.
    ///
    /// The protocol layer's `poll_rgba` copies only the rows of the single
    /// decoded rectangle into the caller's buffer; it does not fill the
    /// whole frame. The write slot must therefore contain the previous
    /// complete frame before incremental rectangles are applied to it.
    /// `publish` maintains that invariant by seeding the inactive slot
    /// with exactly the rows that changed (announced via [`mark_rows`] /
    /// [`mark_full`]), so with unchanged dimensions this slot already
    /// holds the latest pixels. Resizing or changing dimensions wipes it
    /// instead (and forces a full reseed at the next publish): only a full
    /// update is guaranteed after a resize/reconnect.
    ///
    /// Why this matters: without the previous complete frame, the first
    /// full frame was overwritten on the very next publish by a slot
    /// containing only the small incremental rectangle (black canvas with
    /// stray rectangles).
    fn prepare(&mut self, w: u32, h: u32) -> &mut [u8] {
        let need = w as usize * h as usize * rfb_link::BYTES_PER_PIXEL;
        let write = self.write_slot;
        if self.dims[write] != (w, h) || self.slots[write].len() != need {
            let slot = &mut self.slots[write];
            slot.clear();
            slot.resize(need, 0);
            self.dims[write] = (w, h);
            // Wiped: the slot no longer composes on the latest frame —
            // force a full reseed of the sibling at the next publish.
            self.mark_full();
        }
        &mut self.slots[write]
    }

    /// Record that frame rows `start..end` of the current write slot were
    /// rewritten by the decoder. Call after `prepare` + a `Frame` poll
    /// result (the rows `poll_rgba` copied into the buffer), before
    /// `publish`. Out-of-range rows are clamped at publish time; marking
    /// rows that were not actually written is harmless (the sibling holds
    /// identical bytes there).
    pub fn mark_rows(&mut self, start: u32, end: u32) {
        if end <= start {
            return;
        }
        let w = &mut self.written[self.write_slot];
        if w.full {
            return; // already covers the whole slot
        }
        w.ranges.push((start, end));
        if w.ranges.len() > 256 {
            // Degenerate (far more marks per publish than the net thread
            // ever produces): fall back to a full reseed — still correct.
            w.full = true;
            w.ranges.clear();
        }
    }

    /// Copy exactly one decoded rectangle's columns from the session
    /// framebuffer composite into the write slot. Only the rectangle's
    /// own pixels are touched — columns outside it keep the slot's
    /// previous composite. (Copying whole rows instead clobbered
    /// same-row neighbours with stale scratch content whenever a
    /// server sent tiled rects sharing rows: the residual-image bug.)
    /// Marks the rows for the sibling reseed and records the rect as
    /// dirty for the UI's tiled texture upload.
    #[allow(clippy::too_many_arguments)] // rect coords + dims; a struct would not clarify
    pub fn copy_rect_columns(
        &mut self,
        src: &[u8],
        w: u32,
        h: u32,
        x: u32,
        y: u32,
        rect_w: u32,
        rect_h: u32,
    ) {
        let stride = w as usize * rfb_link::BYTES_PER_PIXEL;
        let slot = self.prepare(w, h);
        let x0 = x as usize * rfb_link::BYTES_PER_PIXEL;
        let seg = rect_w as usize * rfb_link::BYTES_PER_PIXEL;
        for row in y..y.saturating_add(rect_h) {
            let so = row as usize * stride + x0;
            let eo = so + seg;
            if eo <= slot.len() && eo <= src.len() {
                slot[so..eo].copy_from_slice(&src[so..eo]);
            }
        }
        self.mark_rows(y, y.saturating_add(rect_h));
        // UI dirty tracking (bounded: collapse to full past the cap).
        if self.dirty_rects.len() > 512 {
            self.dirty_full = true;
            self.dirty_rects.clear();
        } else if !self.dirty_full {
            self.dirty_rects.push((x, y, rect_w, rect_h));
        }
    }

    /// Copy a whole decoded frame (reconnect / resize) into the write
    /// slot and mark the slot fully rewritten for the sibling reseed
    /// (and fully dirty for the UI's tiled textures).
    pub fn copy_full_from(&mut self, src: &[u8], w: u32, h: u32) {
        let slot = self.prepare(w, h);
        let n = slot.len().min(src.len());
        slot[..n].copy_from_slice(&src[..n]);
        self.mark_full();
    }

    /// Drain the UI-visible dirty set: `(full_frame, rects)`.
    pub fn take_dirty(&mut self) -> (bool, Vec<(u32, u32, u32, u32)>) {
        let full = self.dirty_full;
        self.dirty_full = false;
        (full, std::mem::take(&mut self.dirty_rects))
    }

    /// Record that the whole current write slot was rewritten (resize /
    /// reconnect full-frame copy): the next publish reseeds the inactive
    /// slot completely, and the UI treats the frame as fully dirty.
    pub fn mark_full(&mut self) {
        let w = &mut self.written[self.write_slot];
        w.full = true;
        w.ranges.clear();
        self.dirty_full = true;
        self.dirty_rects.clear();
    }

    /// Net thread: call after writing pixels into the buffer returned by
    /// `prepare` (and after announcing what was written via [`mark_rows`] /
    /// [`mark_full`]). Flips the slots, bumps the global frame counter, and
    /// seeds the new inactive slot with the rows that changed. The sibling
    /// already equals the latest frame everywhere else (invariant: after a
    /// publish both slots hold the latest frame; between publishes the
    /// write slot differs from it only in the announced rows), so copying
    /// just those rows keeps partial updates composing over the latest
    /// frame at a fraction of the old full-frame memcpy cost.
    pub fn publish(&mut self, w: u32, h: u32) {
        self.counter = self.counter.wrapping_add(1);
        let write = self.write_slot;
        let meta = &mut self.meta[write];
        meta.width = w;
        meta.height = h;
        meta.frame_no = self.counter;
        self.dims[write] = (w, h);
        self.latest = Some(write);
        let next = write ^ 1;
        self.write_slot = next;
        self.dims[next] = (w, h);
        // Match the sibling's length first (resize / first frame). A fresh
        // resize means the sibling's content is stale everywhere.
        let need = self.slots[write].len();
        let resized = self.slots[next].len() != need;
        if resized {
            self.slots[next].resize(need, 0);
        }
        let full = self.written[write].full || resized;
        let (first, second) = self.slots.split_at_mut(1);
        let (src, dst) = if write == 0 {
            (&first[0], &mut second[0])
        } else {
            (&second[0], &mut first[0])
        };
        let stride = w as usize * rfb_link::BYTES_PER_PIXEL;
        let mut copied = 0u64;
        if full {
            let n = src.len().min(dst.len());
            if let (Some(s), Some(d)) = (src.get(..n), dst.get_mut(..n)) {
                d.copy_from_slice(s);
                copied = n as u64;
            }
        } else {
            // `self.written` and `self.slots` are disjoint fields, so the
            // ranges can be read while the slots are split-borrowed.
            for &(start, end) in &self.written[write].ranges {
                let s = (start as usize).saturating_mul(stride);
                let e = (end as usize).saturating_mul(stride).min(src.len());
                if s < e && e <= dst.len() {
                    if let (Some(sd), Some(dd)) = (src.get(s..e), dst.get_mut(s..e)) {
                        dd.copy_from_slice(sd);
                        copied += (e - s) as u64;
                    }
                }
            }
        }
        self.copied_bytes += copied;
        // Reset the record *in place* — `ranges.clear()` keeps the Vec's
        // capacity, so steady-state publishing allocates nothing. The
        // sibling's record was cleared when it was seeded at the previous
        // publish.
        let rec = &mut self.written[write];
        rec.full = false;
        rec.ranges.clear();
    }

    /// Cumulative bytes copied while seeding the inactive slot (see
    /// [`PingPong::copied_bytes`]). Test/reporting hook only.
    #[cfg(test)]
    pub fn copied_bytes(&self) -> u64 {
        self.copied_bytes
    }

    /// Update metadata without publishing pixels (e.g. remote resize).
    pub fn set_meta(&mut self, w: u32, h: u32) {
        for m in &mut self.meta {
            m.width = w;
            m.height = h;
        }
    }

    /// UI thread: copy out the latest complete frame (short lock hold).
    /// Returns `None` until the first frame is published.
    pub fn read_latest(&mut self) -> Option<(FrameMeta, &[u8])> {
        let idx = self.latest?;
        let meta = self.meta[idx];
        Some((meta, self.slots[idx].as_slice()))
    }
}

impl Default for PingPong {
    fn default() -> Self {
        Self::new()
    }
}

/// Bounded frame notification payload (tiny; the bytes live in the ping-pong).
pub type FrameNotify = u64;

pub type SharedFb = Arc<Mutex<PingPong>>;

// ---------------------------------------------------------------------------
// Commands / events
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub enum NetCommand {
    /// Start (re)connecting with these parameters.
    Connect {
        host: String,
        port: u16,
        password: Option<String>,
        auto_reconnect: bool,
    },
    Disconnect,
    /// Manual 「再接続」: reset backoff and reconnect immediately.
    ReconnectNow,
    /// 再描画 button: non-incremental full refresh.
    RequestFullRefresh,
    SendKeysym {
        keysym: u32,
        down: bool,
    },
    SendPointer {
        x: u16,
        y: u16,
        buttons: u8,
    },
    SendClipboard(String),
    /// Focus lost / app closing: unstick everything.
    ReleaseAllInputs,
    Quit,
}

#[derive(Clone, Debug)]
pub enum NetEvent {
    Connected {
        width: u32,
        height: u32,
        name: String,
    },
    DesktopResized {
        width: u32,
        height: u32,
    },
    Bell,
    ClipboardText(String),
    Disconnected {
        reason: String,
    },
    /// Auto-reconnect pending: attempt number and wait time in
    /// **milliseconds** (fractional-second display, DEBUG_REPORT R10).
    ReconnectWait {
        attempt: u32,
        delay_ms: u64,
    },
}

pub struct NetHandle {
    pub cmd_tx: std::sync::mpsc::Sender<NetCommand>,
    pub fb: SharedFb,
    pub frame_rx: Receiver<FrameNotify>,
    pub event_rx: Receiver<NetEvent>,
}

impl NetHandle {
    pub fn send(&self, cmd: NetCommand) {
        // Ignore send errors when the thread is gone (shutting down).
        let _ = self.cmd_tx.send(cmd);
    }
}

/// Spawn the network thread.
pub fn spawn() -> NetHandle {
    spawn_with_idle_ping(IDLE_PING_INTERVAL)
}

/// Like [`spawn`], but with a custom idle-ping interval (tests use a short
/// one; the app uses the 60 s default, DEBUG_REPORT R2).
fn spawn_with_idle_ping(idle_ping_interval: Duration) -> NetHandle {
    let (cmd_tx, cmd_rx) = std::sync::mpsc::channel::<NetCommand>();
    let (frame_tx, frame_rx) = std::sync::mpsc::sync_channel::<FrameNotify>(2);
    let (event_tx, event_rx) = std::sync::mpsc::channel::<NetEvent>();
    let fb: SharedFb = Arc::new(Mutex::new(PingPong::new()));
    let fb_thread = Arc::clone(&fb);
    std::thread::Builder::new()
        .name("glintvnc-net".into())
        .spawn(move || run_net_thread(cmd_rx, frame_tx, event_tx, fb_thread, idle_ping_interval))
        .expect("spawn net thread");
    NetHandle {
        cmd_tx,
        fb,
        frame_rx,
        event_rx,
    }
}

#[derive(Default)]
struct SessionState {
    session: Option<rfb_link::ReconnectingSession>,
    auto_reconnect: bool,
    /// Connection is up (as far as we know).
    up: bool,
    attempt: u32,
    /// Instant of the next automatic reconnect attempt (None = not waiting).
    next_retry: Option<Instant>,
    desired: Option<(String, u16, Option<String>)>,
    /// Last known size, for request_update.
    size: (u32, u32),
    /// Consecutive poll errors (reset on any successful poll).
    consecutive_errors: u32,
    /// Consecutive auth failures (R4 give-up counter).
    auth_guard: AuthGuard,
    /// When the server last sent us anything (R2 idle-ping bookkeeping;
    /// `None` while disconnected or erroring).
    last_server_data: Option<Instant>,
    /// Last loop-level update re-request instant (throttles the
    /// keep-one-request-outstanding logic in the net loop).
    last_update_request: Option<Instant>,
}

fn run_net_thread(
    cmd_rx: Receiver<NetCommand>,
    frame_tx: SyncSender<FrameNotify>,
    event_tx: Sender<NetEvent>,
    fb: SharedFb,
    idle_ping_interval: Duration,
) {
    let mut st = SessionState::default();
    loop {
        // Service commands. The timeout only bounds how long the thread
        // sleeps *without* anything to do — any command wakes `recv_timeout`
        // immediately, so command latency is unaffected by these values:
        // * waiting for a scheduled retry → sleep until it is due (was:
        //   wake every 16 ms just to compare instants — ~60 wakeups/s of
        //   pure overhead while disconnected);
        // * fully idle (disconnected, no auto-reconnect pending) → block
        //   until the next command (1 h is just a safety net);
        // * connected → do not sleep here at all: the session poll below
        //   blocks ≤ 8 ms waiting for data, which bounds the loop rate.
        //   (Previously this slept 16 ms before *every* poll, so a
        //   multi-rectangle update drained at ~1 rect/16 ms — seconds of
        //   artificial lag on 1920×1080 desktops.)
        let poll_timeout = match (st.session.is_some(), st.next_retry) {
            (false, Some(t)) => t.saturating_duration_since(Instant::now()),
            (false, None) => Duration::from_secs(3600),
            (true, _) => Duration::ZERO,
        };
        match cmd_rx.recv_timeout(poll_timeout) {
            Ok(cmd) => {
                if handle_command(cmd, &mut st, &event_tx, &fb, &frame_tx) {
                    return; // Quit
                }
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return,
        }

        // Automatic reconnect when its time has come.
        if st.session.is_none() {
            if let (Some(deadline), Some((host, port, password))) =
                (st.next_retry, st.desired.clone())
            {
                if Instant::now() >= deadline {
                    st.next_retry = None;
                    connect(&mut st, &host, port, password.as_deref(), &event_tx, &fb);
                }
            }
        }

        // Half-open connection probe (R2): connected but the server has been
        // silent for `idle_ping_interval` — send a tiny non-incremental
        // update request. It re-arms the protocol core's idle timer, so a
        // silently dead peer is detected within idle_timeout instead of
        // hanging until the OS TCP stack gives up (~15 min).
        if st.up
            && st
                .last_server_data
                .is_some_and(|t| t.elapsed() >= idle_ping_interval)
        {
            if let Some(s) = st.session.as_mut() {
                rfb_link::request_idle_ping(s);
            }
            // Reset the probe clock: if the peer is still dead, the next
            // probe goes out another interval later (the session's own idle
            // timeout fires first and tears the connection down).
            st.last_server_data = Some(Instant::now());
        }

        // Drive the session: one poll per loop iteration.
        if let Some(session) = st.session.as_mut() {
            let (w, h) = rfb_link::framebuffer_size(session);
            {
                let mut guard = fb.lock().unwrap();
                if guard.meta[guard.write_slot].width != w
                    || guard.meta[guard.write_slot].height != h
                {
                    guard.set_meta(w, h);
                }
            }
            // Poll WITHOUT holding the ping-pong lock (holding it across
            // the poll starved the UI's texture upload — the ">20 s lag"
            // bug). `poll_event` decodes into the session's own
            // framebuffer; afterwards we take the lock briefly, copy
            // exactly the decoded rectangle's columns from there into
            // the write slot, mark it dirty and publish — one copy
            // total, no scratch buffer, no whole-row clobbering.
            let res = rfb_link::poll_event(session, Duration::from_millis(8));
            match res {
                Ok(Some(event)) => {
                    st.consecutive_errors = 0;
                    // Any server data resets the idle-ping clock (R2).
                    st.last_server_data = Some(Instant::now());
                    // Apply pixels to the ping-pong before handing the
                    // event on (session borrow ends here; `handle_event`
                    // needs `&mut st` for requests/notifications).
                    let applied_frame_no = match &event {
                        rfb_link::Event::Frame(rect) => {
                            let src = rfb_link::framebuffer(session);
                            let mut guard = fb.lock().unwrap();
                            let (w2, h2) = st.size;
                            guard.copy_rect_columns(
                                src,
                                w2,
                                h2,
                                u32::from(rect.x),
                                u32::from(rect.y),
                                u32::from(rect.width),
                                u32::from(rect.height),
                            );
                            guard.publish(w2, h2);
                            Some(guard.meta[guard.latest.unwrap()].frame_no)
                        }
                        rfb_link::Event::Connected { width, height, .. }
                        | rfb_link::Event::DesktopSize { width, height } => {
                            let src = rfb_link::framebuffer(session);
                            let mut guard = fb.lock().unwrap();
                            guard.copy_full_from(src, *width, *height);
                            if let rfb_link::Event::DesktopSize { .. } = &event {
                                guard.set_meta(*width, *height);
                            }
                            None
                        }
                        _ => None,
                    };
                    if handle_event(event, &mut st, &event_tx, &fb, &frame_tx, applied_frame_no) {
                        return;
                    }
                }
                Ok(None) => {
                    st.consecutive_errors = 0;
                }
                Err(_e) => {
                    if st.consecutive_errors == 0 {
                        log::debug!("net poll error: {_e}");
                    }
                    // Protocol-level error. `ReconnectingSession::poll_rgba`
                    // has already released inputs and torn the session down;
                    // its *next* poll yields `Event::Disconnected`, which is
                    // the single source for the user-visible disconnect and
                    // the reconnect scheduling below (handle_event). Sending
                    // anything from here as well would duplicate the events
                    // and double-count the backoff attempt.
                    st.consecutive_errors += 1;
                    // No idle pings while the session is erroring out (R2).
                    st.last_server_data = None;
                    // Give the wrapper ~30 polls to recover on its own before
                    // dropping it (works whether or not it self-reconnects).
                    if st.consecutive_errors > 30 {
                        st.session = None;
                        st.up = false;
                    }
                }
            }
        }

        // Keep exactly one update request outstanding while connected.
        // The event-driven requests in `handle_event` cover Frame /
        // DesktopSize boundaries, but a server that answers with an
        // empty (0-rect) update — e.g. macOS while its display is
        // asleep — clears the outstanding flag without producing any
        // event, and the stream then stalled until the 60 s idle ping.
        // Re-requesting here (throttled) picks the stream back up as
        // soon as the server starts producing frames again. A dead
        // server never clears `awaiting`, so this cannot flood it; the
        // idle-timeout/ping logic above handles that case.
        if st.up {
            let due = st
                .last_update_request
                .is_none_or(|t| t.elapsed() >= Duration::from_millis(250));
            if due {
                if let Some(s) = st.session.as_mut() {
                    if !rfb_link::awaiting_update(s) {
                        let (w, h) = st.size;
                        s.request_update(true, 0, 0, w as u16, h as u16);
                        st.last_update_request = Some(Instant::now());
                    }
                }
            }
        }
    }
}

/// Returns true if the thread should exit.
fn handle_command(
    cmd: NetCommand,
    st: &mut SessionState,
    event_tx: &Sender<NetEvent>,
    fb: &SharedFb,
    _frame_tx: &SyncSender<FrameNotify>,
) -> bool {
    match cmd {
        NetCommand::Quit => true,
        NetCommand::Connect {
            host,
            port,
            password,
            auto_reconnect,
        } => {
            st.desired = Some((host, port, password));
            st.auto_reconnect = auto_reconnect;
            st.next_retry = None;
            st.attempt = 0;
            st.session = None;
            // Explicit (re)connect by the user: fresh auth-failure budget.
            st.auth_guard = AuthGuard::default();
            let (host, port, password) = st.desired.clone().expect("just set");
            connect(st, &host, port, password.as_deref(), event_tx, fb);
            false
        }
        NetCommand::Disconnect => {
            disconnect(st, event_tx, "ユーザーによる切断".into());
            st.desired = None;
            false
        }
        NetCommand::ReconnectNow => {
            let (host, port, password) = match st.desired.clone() {
                Some(d) => d,
                None => return false,
            };
            st.attempt = 0;
            st.next_retry = None;
            st.session = None;
            // Explicit user retry: fresh auth-failure budget (R4).
            st.auth_guard = AuthGuard::default();
            connect(st, &host, port, password.as_deref(), event_tx, fb);
            false
        }
        NetCommand::RequestFullRefresh => {
            if let Some(s) = st.session.as_mut() {
                rfb_link::request_full_refresh(s);
            }
            false
        }
        NetCommand::SendKeysym { keysym, down } => {
            if let Some(s) = st.session.as_mut() {
                rfb_link::send_keysym(s, keysym, down);
            }
            false
        }
        NetCommand::SendPointer { x, y, buttons } => {
            if let Some(s) = st.session.as_mut() {
                rfb_link::send_pointer(s, x, y, buttons);
            }
            false
        }
        NetCommand::SendClipboard(text) => {
            if st.up {
                if let Some(s) = st.session.as_mut() {
                    rfb_link::send_clipboard(s, &text);
                    log::info!("ClientCutText sent (len={})", text.len());
                }
            }
            false
        }
        NetCommand::ReleaseAllInputs => {
            if let Some(s) = st.session.as_mut() {
                rfb_link::release_all_inputs(s);
            }
            false
        }
    }
}

fn connect(
    st: &mut SessionState,
    host: &str,
    port: u16,
    password: Option<&str>,
    event_tx: &Sender<NetEvent>,
    fb: &SharedFb,
) {
    // Never put a password on the log.
    log::info!(
        "connecting to {host}:{port} (password: {})",
        password.is_some()
    );
    let cfg = rfb_link::make_config(host, port, password);
    match rfb_link::ReconnectingSession::connect(&cfg) {
        Ok(session) => {
            let (w, h) = rfb_link::framebuffer_size(&session);
            st.session = Some(session);
            st.up = true;
            st.attempt = 0;
            st.size = (w, h);
            // Success resets the auth-failure counter and arms the idle
            // probe clock (R2/R4).
            st.auth_guard.record(None);
            st.last_server_data = Some(Instant::now());
            fb.lock().unwrap().set_meta(w, h);
            let _ = event_tx.send(NetEvent::Connected {
                width: w,
                height: h,
                name: host.to_string(),
            });
        }
        Err(e) => {
            st.up = false;
            st.last_server_data = None;
            let give_up = st.auth_guard.record(Some(&e));
            st.attempt += 1;
            let delay = rfb_link::next_backoff(st.attempt);
            if give_up {
                // R4: repeated authentication failures (wrong password) are
                // not transient — stop auto-reconnecting and let the UI show
                // the final error instead of a reconnect countdown that can
                // never succeed.
                log::info!(
                    "giving up after {MAX_CONSECUTIVE_AUTH_FAILURES} consecutive auth failures"
                );
                st.next_retry = None;
                let _ = event_tx.send(NetEvent::Disconnected {
                    reason: format!(
                        "{e} — 認証失敗が{MAX_CONSECUTIVE_AUTH_FAILURES}回続いたため自動再接続を停止しました"
                    ),
                });
                return;
            }
            let _ = event_tx.send(NetEvent::Disconnected {
                reason: format!("{e}"),
            });
            if st.auto_reconnect {
                let _ = event_tx.send(NetEvent::ReconnectWait {
                    attempt: st.attempt,
                    delay_ms: delay_to_ms(delay),
                });
                st.next_retry = Some(Instant::now() + delay);
            }
        }
    }
}

fn disconnect(st: &mut SessionState, event_tx: &Sender<NetEvent>, reason: String) {
    // Always release inputs first (PLAN: 切断時は必ずキーリリース).
    if let Some(s) = st.session.as_mut() {
        rfb_link::release_all_inputs(s);
    }
    st.session = None;
    st.up = false;
    st.next_retry = None;
    st.last_server_data = None;
    let _ = event_tx.send(NetEvent::Disconnected { reason });
}

/// Returns true if the thread should exit.
/// `applied_frame_no` is `Some(frame_no)` for `Frame` events whose
/// pixels were already copied into the ping-pong and published by the
/// caller (single lock hold, session borrow ended before this call).
fn handle_event(
    event: rfb_link::Event,
    st: &mut SessionState,
    event_tx: &Sender<NetEvent>,
    _fb: &SharedFb,
    frame_tx: &SyncSender<FrameNotify>,
    applied_frame_no: Option<u64>,
) -> bool {
    match event {
        rfb_link::Event::Connected {
            width,
            height,
            name,
        } => {
            st.up = true;
            st.attempt = 0;
            st.size = (width, height);
            // Success resets the auth-failure counter (R4) and arms the
            // idle-probe clock (R2).
            st.auth_guard.record(None);
            st.last_server_data = Some(Instant::now());
            // Pixels were already applied to the ping-pong by the caller
            // (`copy_full_from` + full-dirty mark). Nothing else to do
            // here for rendering. (The app's own reconnect goes through
            // `connect()` instead, which never produces this event —
            // defensive handling regardless.)
            let _ = event_tx.send(NetEvent::Connected {
                width,
                height,
                name,
            });
            // Ask for the first full frame (non-incremental) — unless one is
            // already outstanding from (re)connect, to avoid queueing a
            // duplicate full update on the server.
            if let Some(s) = st.session.as_mut() {
                if !rfb_link::awaiting_update(s) {
                    rfb_link::request_full_refresh(s);
                }
            }
        }
        rfb_link::Event::Frame(rect) => {
            // Pixels already copied + published by the caller.
            let (w, h) = st.size;
            let frame_no = applied_frame_no.unwrap_or(0);
            if frame_no <= 5 {
                log::debug!(
                    "net Frame rect={rect:?} frame_no={frame_no} awaiting={}",
                    st.session.as_ref().is_some_and(rfb_link::awaiting_update)
                );
            }
            // Bounded channel: drop notification when the UI is behind —
            // the ping-pong always holds the latest frame anyway.
            match frame_tx.try_send(frame_no) {
                Ok(()) | Err(TrySendError::Full(_)) => {}
                Err(TrySendError::Disconnected(_)) => return true,
            }
            // Keep the update loop going — but only request the next batch
            // once the current update is fully consumed. Requesting after
            // every rectangle queued a duplicate full-screen incremental
            // update per rect on the server; its encoder backlog then grew
            // unboundedly (multi-second display lag, scroll starvation).
            if let Some(s) = st.session.as_mut() {
                if !rfb_link::awaiting_update(s) {
                    s.request_update(true, 0, 0, w as u16, h as u16);
                }
            }
        }
        rfb_link::Event::DesktopSize { width, height } => {
            log::debug!("net DesktopSize {width}x{height}");
            st.size = (width, height);
            // Pixels/meta already applied by the caller (full copy +
            // set_meta under the same lock hold).
            let _ = event_tx.send(NetEvent::DesktopResized { width, height });
            // DesktopSize ends the update: kick the next one going.
            if let Some(s) = st.session.as_mut() {
                if !rfb_link::awaiting_update(s) {
                    s.request_update(true, 0, 0, width as u16, height as u16);
                }
            }
        }
        rfb_link::Event::Bell => {
            let _ = event_tx.send(NetEvent::Bell);
        }
        rfb_link::Event::ClipboardText(text) => {
            log::info!("ServerCutText received (len={})", text.len());
            let _ = event_tx.send(NetEvent::ClipboardText(text));
        }
        rfb_link::Event::Disconnected { reason } => {
            // Core already released inputs; mirror locally, then schedule.
            st.up = false;
            st.last_server_data = None;
            let _ = event_tx.send(NetEvent::Disconnected {
                reason: reason.clone(),
            });
            if st.auto_reconnect && st.desired.is_some() {
                st.attempt += 1;
                let delay = rfb_link::next_backoff(st.attempt);
                let _ = event_tx.send(NetEvent::ReconnectWait {
                    attempt: st.attempt,
                    delay_ms: delay_to_ms(delay),
                });
                st.next_retry = Some(Instant::now() + delay);
                // Keep the session object (per PLAN A it re-enters connecting
                // state); if the wrapper exposes only Err-based failure our
                // poll error path above recreates it.
                if st.session.is_some() {
                    st.session = None;
                }
            } else {
                st.session = None;
            }
        }
        rfb_link::Event::ReconnectWait { attempt, delay } => {
            st.next_retry = Some(Instant::now() + delay);
            let _ = event_tx.send(NetEvent::ReconnectWait {
                attempt,
                delay_ms: delay_to_ms(delay),
            });
        }
        // Cursor shape updates don't change our rendering (the remote cursor
        // is drawn by the server's framebuffer when Cursor pseudo-encoding is
        // disabled; we simply forward a bell-equivalent no-op).
        rfb_link::Event::Cursor { .. } => {
            // A cursor rect can be the last one of an update; keep the
            // request chain alive if so (pseudo-encoding is not advertised,
            // so this is purely defensive).
            if let Some(s) = st.session.as_mut() {
                if !rfb_link::awaiting_update(s) {
                    let (w, h) = st.size;
                    s.request_update(true, 0, 0, w as u16, h as u16);
                }
            }
        }
    }
    false
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pingpong_publish_and_read() {
        let mut pp = PingPong::new();
        assert!(pp.read_latest().is_none(), "no frame before publish");
        // Simulate writing slot 0 then publishing. (The first `prepare`
        // wipes the slot, which forces a full reseed by itself.)
        pp.prepare(4, 2).fill(7);
        pp.publish(4, 2);
        let (meta, buf) = pp.read_latest().unwrap();
        assert_eq!((meta.width, meta.height, meta.frame_no), (4, 2, 1));
        assert_eq!(buf.len(), 4 * 2 * 4);
        assert!(buf.iter().all(|&b| b == 7));
        // Write next frame into the other slot; latest stays readable.
        // `fill` rewrites the whole slot, so announce it as a full write.
        pp.prepare(4, 2).fill(9);
        pp.mark_full();
        assert_eq!(pp.read_latest().unwrap().0.frame_no, 1, "still old frame");
        pp.publish(4, 2);
        let (meta, buf) = pp.read_latest().unwrap();
        assert_eq!(meta.frame_no, 2);
        assert!(buf.iter().all(|&b| b == 9));
    }

    /// Incremental updates write only a sub-rectangle into the inactive slot.
    /// That slot must start as a copy of the latest complete frame so the
    /// published frame stays a full composite (regression: publish used to
    /// replace the full frame with a mostly-empty slot after the 1st update).
    #[test]
    fn pingpong_composes_partial_updates_over_latest_frame() {
        let mut pp = PingPong::new();
        // Full 4x2 frame: every pixel = 10.
        pp.prepare(4, 2).fill(10);
        pp.publish(4, 2);
        // Simulate poll_rgba writing only a 1x1 pixel at (1, 1) = pixel index 5.
        {
            let buf = pp.prepare(4, 2);
            buf[5 * 4..5 * 4 + 4].copy_from_slice(&[99, 98, 97, 96]);
        }
        pp.mark_rows(1, 2); // pixel 5 lives in frame row 1
        pp.publish(4, 2);
        let (meta, buf) = pp.read_latest().unwrap();
        assert_eq!(meta.frame_no, 2);
        assert_eq!((meta.width, meta.height), (4, 2));
        assert_eq!(&buf[5 * 4..5 * 4 + 4], &[99, 98, 97, 96]);
        for px in 0..8 {
            if px != 5 {
                assert_eq!(
                    &buf[px * 4..px * 4 + 4],
                    &[10, 10, 10, 10],
                    "pixel {px} must survive the incremental publish"
                );
            }
        }
        // A third partial update lands in the other slot and also composes.
        {
            let buf = pp.prepare(4, 2);
            buf[0..4].copy_from_slice(&[1, 2, 3, 4]);
        }
        pp.mark_rows(0, 1); // pixel 0 lives in frame row 0
        pp.publish(4, 2);
        let (meta, buf) = pp.read_latest().unwrap();
        assert_eq!(meta.frame_no, 3);
        assert_eq!(&buf[0..4], &[1, 2, 3, 4]);
        assert_eq!(&buf[5 * 4..5 * 4 + 4], &[99, 98, 97, 96]);
        assert_eq!(&buf[7 * 4..7 * 4 + 4], &[10, 10, 10, 10]);
    }

    #[test]
    fn pingpong_resizes_between_frames() {
        let mut pp = PingPong::new();
        pp.prepare(8, 4).fill(1);
        pp.publish(8, 4);
        pp.prepare(2, 2).fill(2);
        pp.publish(2, 2);
        let (meta, buf) = pp.read_latest().unwrap();
        assert_eq!((meta.width, meta.height), (2, 2));
        assert_eq!(buf.len(), 2 * 2 * 4);
        assert!(buf.iter().all(|&b| b == 2));
        pp.set_meta(3, 3);
        assert_eq!(pp.meta[0].width, 3);
        assert_eq!(pp.meta[1].width, 3);
    }

    /// Task A measurement: seeding the inactive slot must copy only the
    /// rows the last update rewrote — not the full frame per publish.
    /// The old implementation copied `w*h*4` bytes on *every* publish.
    #[test]
    fn pingpong_seed_copies_only_dirty_rows() {
        let mut pp = PingPong::new();
        let (w, h) = (64u32, 48u32);
        let frame = w as usize * h as usize * 4;

        // First publish: full-frame seed (the sibling is empty).
        pp.prepare(w, h).fill(0xAA);
        pp.publish(w, h);
        assert_eq!(
            pp.copied_bytes() as usize,
            frame,
            "first publish seeds the whole frame"
        );

        // Partial update: rows 10..14 rewritten (4 rows).
        {
            let buf = pp.prepare(w, h);
            let at = 10 * w as usize * 4;
            buf[at..at + 4 * w as usize * 4].fill(0x55);
        }
        pp.mark_rows(10, 14);
        pp.publish(w, h);
        assert_eq!(
            pp.copied_bytes() as usize,
            frame + 4 * w as usize * 4,
            "partial publish seeds only the 4 rewritten rows"
        );
        // Composition still correct: untouched rows keep the old frame.
        let (meta, buf) = pp.read_latest().unwrap();
        assert_eq!((meta.width, meta.height), (w, h));
        assert!(buf[0..w as usize * 4].iter().all(|&b| b == 0xAA));
        let r10 = 10 * w as usize * 4;
        assert!(buf[r10..r10 + w as usize * 4].iter().all(|&b| b == 0x55));

        // 100 further partial publishes (2 rows each): the old scheme
        // copied 100 full frames here; the dirty-row scheme copies 2 rows.
        let base = pp.copied_bytes();
        for _ in 0..100 {
            {
                let buf = pp.prepare(w, h);
                let at = 20 * w as usize * 4;
                buf[at..at + w as usize * 4].fill(0x33);
            }
            pp.mark_rows(20, 22);
            pp.publish(w, h);
        }
        let spent = pp.copied_bytes() - base;
        assert_eq!(spent, 100 * 2 * w as u64 * 4, "2 rows per partial publish");
        let old_would_be = 100 * w as u64 * h as u64 * 4;
        assert!(
            old_would_be >= spent * 20,
            "dirty-row seeding must be a large win (old {old_would_be} B vs new {spent} B)"
        );
        println!(
            "seed bytes for 101 partial publishes of a {w}x{h} frame: old scheme = {} B, new scheme = {} B ({:.1}x less)",
            frame as u64 + old_would_be,
            pp.copied_bytes(),
            (frame as u64 + old_would_be) as f64 / pp.copied_bytes() as f64
        );
    }

    /// `mark_full` (resize / reconnect full-frame copy by `poll_rgba`)
    /// must reseed the sibling completely, even after partial marks.
    #[test]
    fn pingpong_mark_full_reseeds_completely() {
        let mut pp = PingPong::new();
        let (w, h) = (8u32, 4u32);
        pp.prepare(w, h).fill(1);
        pp.publish(w, h);
        // Simulate poll_rgba's whole-buffer copy (DesktopSize / reconnect):
        // overwrite the slot, announce it as full — the full must win over
        // any partial ranges marked before it.
        {
            let buf = pp.prepare(w, h);
            buf.fill(3);
        }
        pp.mark_rows(1, 2); // a stray partial mark …
        pp.mark_full(); // … must be superseded by the full announcement
        pp.publish(w, h);
        assert_eq!(
            pp.copied_bytes() as usize,
            2 * w as usize * h as usize * 4,
            "full reseed copies the whole frame"
        );
        let (_, buf) = pp.read_latest().unwrap();
        assert!(buf.iter().all(|&b| b == 3));
    }

    /// Regression for the lock-starvation fix + residual-image fix:
    /// the net thread copies exactly a decoded rectangle's columns
    /// from the session framebuffer into the ping-pong. Columns/rows
    /// outside the rectangle must keep the previous composite —
    /// including when tiled rects share rows (the whole-row copy used
    /// to clobber same-row neighbours with stale scratch content).
    /// `copy_full_from` must replace the whole slot.
    #[test]
    fn copy_rect_columns_composes_without_clobbering() {
        let (w, h) = (4u32, 3u32);
        let mut pp = PingPong::new();
        // Full frame (all 7s), then publish; drain the full-dirty mark.
        let full = vec![7u8; (w * h * 4) as usize];
        pp.copy_full_from(&full, w, h);
        pp.publish(w, h);
        let (meta, buf) = pp.read_latest().unwrap();
        assert_eq!(meta.frame_no, 1);
        assert!(buf.iter().all(|&b| b == 7));
        let (is_full, rects) = pp.take_dirty();
        assert!(is_full && rects.is_empty());

        // Session composite: rect columns (x=1..3, rows 1..3) are now
        // 9 (row1) / 5 (row2); everything else differs from the slot
        // (0) but is OUTSIDE the rectangle and must not be copied.
        let mut src = vec![0u8; (w * h * 4) as usize];
        for px in 1..3usize {
            src[(w as usize + px) * 4..(w as usize + px) * 4 + 4].fill(9);
            src[(2 * w as usize + px) * 4..(2 * w as usize + px) * 4 + 4].fill(5);
        }
        pp.copy_rect_columns(&src, w, h, 1, 1, 2, 2);
        pp.publish(w, h);
        let (meta, buf) = pp.read_latest().unwrap();
        assert_eq!(meta.frame_no, 2);
        for px in 0..4usize {
            assert_eq!(
                &buf[px * 4..px * 4 + 4],
                &[7, 7, 7, 7],
                "row0 px{px} untouched"
            );
        }
        for px in [0usize, 3] {
            assert_eq!(
                &buf[(w as usize + px) * 4..(w as usize + px) * 4 + 4],
                &[7, 7, 7, 7],
                "row1 neighbour px{px} must not be clobbered"
            );
            assert_eq!(
                &buf[(2 * w as usize + px) * 4..(2 * w as usize + px) * 4 + 4],
                &[7, 7, 7, 7],
                "row2 neighbour px{px} must not be clobbered"
            );
        }
        for px in 1..3usize {
            assert_eq!(
                &buf[(w as usize + px) * 4..(w as usize + px) * 4 + 4],
                &[9, 9, 9, 9]
            );
            assert_eq!(
                &buf[(2 * w as usize + px) * 4..(2 * w as usize + px) * 4 + 4],
                &[5, 5, 5, 5]
            );
        }
        // Dirty tracking recorded exactly this rect.
        let (is_full, rects) = pp.take_dirty();
        assert!(!is_full);
        assert_eq!(rects, vec![(1, 1, 2, 2)]);

        // Sequential tiles sharing a row must compose, not clobber:
        // tile A (x=0..2, row0 := 3), then tile B (x=2..4, row0 := 4).
        let mut src2 = vec![0u8; (w * h * 4) as usize];
        src2[0..8].fill(3);
        pp.copy_rect_columns(&src2, w, h, 0, 0, 2, 1);
        pp.publish(w, h);
        let mut src3 = vec![0u8; (w * h * 4) as usize];
        src3[8..16].fill(4);
        pp.copy_rect_columns(&src3, w, h, 2, 0, 2, 1);
        pp.publish(w, h);
        let (_, buf) = pp.read_latest().unwrap();
        assert!(buf[0..8].iter().all(|&b| b == 3), "tile A survives tile B");
        assert!(buf[8..16].iter().all(|&b| b == 4), "tile B landed");
        let _ = pp.take_dirty();

        // Short source (clipped copy) must not panic.
        pp.copy_rect_columns(&src[..8], w, h, 0, 0, 4, 3);
        pp.publish(w, h);
        let (_, buf) = pp.read_latest().unwrap();
        assert_eq!(buf.len(), (w * h * 4) as usize);
    }

    /// Reference-model correctness proof: a long sequence of partial rects
    /// (plus occasional full rewrites and one mid-stream resize) must keep
    /// every published frame identical to a plain reference buffer.
    #[test]
    fn pingpong_matches_reference_model() {
        let mut pp = PingPong::new();
        let mut w = 48u32;
        let mut h = 32u32;
        let mut reference = vec![0u8; w as usize * h as usize * 4];
        // Deterministic LCG (no rand dependency).
        let mut seed = 0x1234_5678_u64;
        let mut next = move || {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (seed >> 33) as usize
        };
        for iter in 0..400 {
            // Mid-stream desktop resize (wipe + new dimensions).
            if iter == 150 {
                w = 24;
                h = 64;
                reference = vec![0u8; w as usize * h as usize * 4];
            }
            let stride = w as usize * 4;
            let full = iter % 41 == 0;
            // Choose a rect (or the whole frame) within the framebuffer.
            let (rx, ry, rw, rh) = if full {
                (0, 0, w, h)
            } else {
                let rx = (next() % w as usize) as u32;
                let ry = (next() % h as usize) as u32;
                let rw = (1 + next() % (w as usize - rx as usize)) as u32;
                let rh = (1 + next() % (h as usize - ry as usize)) as u32;
                (rx, ry, rw, rh)
            };
            // Write into the write slot exactly like poll_rgba would, and
            // mirror every byte into the reference buffer.
            {
                let buf = pp.prepare(w, h);
                if full {
                    for (i, (b, r)) in buf.iter_mut().zip(reference.iter_mut()).enumerate() {
                        let v = (i as u8).wrapping_mul(3).wrapping_add(iter as u8);
                        *b = v;
                        *r = v;
                    }
                } else {
                    for row in ry..ry + rh {
                        for col in rx..rx + rw {
                            let base = row as usize * stride + col as usize * 4;
                            for c in 0..4 {
                                let v = ((row * 7 + col * 13 + c as u32 * 31 + iter as u32) % 251)
                                    as u8;
                                buf[base + c] = v;
                                reference[base + c] = v;
                            }
                        }
                    }
                }
            }
            if full {
                pp.mark_full();
            } else {
                pp.mark_rows(ry, ry + rh);
            }
            pp.publish(w, h);
            let (meta, buf) = pp.read_latest().unwrap();
            assert_eq!((meta.width, meta.height), (w, h), "iter {iter}");
            assert_eq!(buf, &reference[..], "iter {iter}: frame diverged");
        }
    }

    /// Task D (memory): many publish cycles with partial rects must keep
    /// the ping-pong's *own* heap footprint flat — the two slots and the
    /// dirty-row trackers are reused, and steady-state publishing performs
    /// no allocations (the seeding byte counter is exact, too).
    ///
    /// Process RSS is printed for the debug report but deliberately *not*
    /// asserted: this binary runs its unit tests in parallel threads, so
    /// unrelated tests' allocations would pollute an RSS bound. (The
    /// rfb-protocol `tests/leak.rs` suite carries the asserted RSS bounds
    /// in a dedicated binary.)
    #[test]
    fn publish_cycles_keep_footprint_flat() {
        let mut pp = PingPong::new();
        let (w, h) = (128u32, 96u32);
        let row_bytes = w as usize * 4;

        /// Heap footprint owned by the ping-pong itself (slots + trackers).
        fn footprint(pp: &PingPong) -> usize {
            pp.slots.iter().map(|s| s.capacity()).sum::<usize>()
                + pp.written
                    .iter()
                    .map(|wr| wr.ranges.capacity() * std::mem::size_of::<(u32, u32)>())
                    .sum::<usize>()
        }

        let publish_one = |pp: &mut PingPong, i: usize| {
            let row = i % h as usize;
            {
                let buf = pp.prepare(w, h);
                let at = row * row_bytes;
                buf[at..at + row_bytes].fill(i as u8);
            }
            pp.mark_rows(row as u32, row as u32 + 1);
            pp.publish(w, h);
            let _ = pp.read_latest();
        };

        // Warm-up so allocator arenas settle.
        for i in 0..200 {
            publish_one(&mut pp, i);
        }
        let before_fp = footprint(&pp);
        let before_rss = rss_kib();
        let base_copied = pp.copied_bytes();

        for i in 0..20_000 {
            publish_one(&mut pp, i);
        }

        let after_fp = footprint(&pp);
        let after_rss = rss_kib();
        // Exact seeding accounting: every measured publish copied exactly
        // the one marked row (no full-frame seeding, no missed rows).
        assert_eq!(
            pp.copied_bytes() - base_copied,
            20_000 * row_bytes as u64,
            "seeding byte accounting drifted over 20k publishes"
        );
        assert_eq!(
            after_fp, before_fp,
            "ping-pong footprint grew over 20k publish cycles — per-publish allocation?"
        );
        assert!(
            after_fp <= 2 * w as usize * h as usize * 4 + 4096,
            "footprint {after_fp} B exceeds the two slot sizes"
        );
        let growth = after_rss.saturating_sub(before_rss);
        println!(
            "publish cycles: footprint = {after_fp} B (flat), seeding = {} B exact; RSS before = {before_rss} KiB, after 20k cycles = {after_rss} KiB (includes parallel-test noise), growth = {growth} KiB",
            pp.copied_bytes()
        );
    }

    /// Resident set size in KiB from /proc/self/statm (Linux).
    fn rss_kib() -> u64 {
        let s = std::fs::read_to_string("/proc/self/statm").expect("read statm");
        let mut it = s.split_whitespace();
        let _total_pages: u64 = it.next().unwrap().parse().unwrap();
        let resident_pages: u64 = it.next().unwrap().parse().unwrap();
        resident_pages * 4 // 4 KiB pages
    }

    /// The notification channel must drop when full (UI slower than net).
    #[test]
    fn bounded_channel_drops_when_full() {
        let (tx, rx) = std::sync::mpsc::sync_channel::<FrameNotify>(2);
        tx.send(1).unwrap();
        tx.send(2).unwrap();
        assert!(matches!(tx.try_send(3), Err(TrySendError::Full(_))));
        assert_eq!(rx.recv().unwrap(), 1);
        assert_eq!(rx.recv().unwrap(), 2);
    }

    /// Cross-thread ping-pong sanity (the real usage pattern).
    #[test]
    fn pingpong_across_threads() {
        let fb: SharedFb = Arc::new(Mutex::new(PingPong::new()));
        let fb2 = Arc::clone(&fb);
        let handle = std::thread::spawn(move || {
            for i in 1..=100u64 {
                let mut g = fb2.lock().unwrap();
                g.prepare(2, 2).fill((i % 255) as u8);
                g.mark_full(); // `fill` rewrites the whole slot
                g.publish(2, 2);
            }
        });
        handle.join().unwrap();
        let mut g = fb.lock().unwrap();
        let (meta, buf) = g.read_latest().unwrap();
        assert_eq!(meta.frame_no, 100);
        assert_eq!(buf.len(), 2 * 2 * 4);
    }

    // -----------------------------------------------------------------------
    // R4: auth-failure give-up counter
    // -----------------------------------------------------------------------

    fn auth_err() -> rfb_link::Error {
        rfb_link::Error::AuthFailed("mock rejection".into())
    }

    fn io_err() -> rfb_link::Error {
        rfb_link::Error::Io(std::io::Error::new(
            std::io::ErrorKind::ConnectionRefused,
            "refused",
        ))
    }

    #[test]
    fn auth_guard_gives_up_after_five_consecutive_failures() {
        let mut g = AuthGuard::default();
        for i in 1..=4 {
            assert!(
                !g.record(Some(&auth_err())),
                "failure {i} must keep retrying"
            );
        }
        assert!(
            g.record(Some(&auth_err())),
            "the 5th consecutive auth failure must stop auto-reconnect"
        );
        // Success resets the counter: a later failure run starts from zero.
        assert!(!g.record(None));
        assert_eq!(g.consecutive, 0);
        for i in 1..=4 {
            assert!(!g.record(Some(&auth_err())), "fresh run, failure {i}");
        }
        assert!(g.record(Some(&auth_err())));
    }

    #[test]
    fn auth_guard_resets_on_non_auth_errors() {
        let mut g = AuthGuard::default();
        assert!(!g.record(Some(&auth_err())));
        assert!(!g.record(Some(&auth_err())));
        // A non-auth failure (e.g. connection refused) is not an auth
        // problem: the counter starts over, backoff keeps running.
        assert!(!g.record(Some(&io_err())));
        assert_eq!(g.consecutive, 0);
        for i in 1..=4 {
            assert!(!g.record(Some(&auth_err())), "fresh count after reset: {i}");
        }
        assert!(g.record(Some(&auth_err())));
    }

    #[test]
    fn delay_ms_keeps_sub_second_backoffs() {
        // R10 regression: 0.55 s must not become 0.
        let d = rfb_link::next_backoff(1);
        let ms = delay_to_ms(d);
        assert!((500..1000).contains(&ms), "got {ms} ms");
    }
}

// ---------------------------------------------------------------------------
// Net-thread integration tests (real sockets + mock RFB servers)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod net_thread_tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpStream;

    const PF_RGBA: [u8; 16] = [32, 24, 0, 1, 0, 255, 0, 255, 0, 255, 0, 8, 16, 0, 0, 0];

    fn u16b(v: u16) -> [u8; 2] {
        v.to_be_bytes()
    }

    fn u32b(v: u32) -> [u8; 4] {
        v.to_be_bytes()
    }

    /// FramebufferUpdate header for `nrects` rectangles (type 0 + pad).
    fn update_header(nrects: u16) -> Vec<u8> {
        let mut v = vec![0u8, 0];
        v.extend_from_slice(&u16b(nrects));
        v
    }

    fn read_n(s: &mut TcpStream, n: usize) -> Vec<u8> {
        let mut buf = vec![0u8; n];
        s.read_exact(&mut buf).unwrap();
        buf
    }

    fn mock_server_init(w: u16, h: u16, name: &str) -> Vec<u8> {
        let mut v = Vec::new();
        v.extend_from_slice(&u16b(w));
        v.extend_from_slice(&u16b(h));
        v.extend_from_slice(&PF_RGBA);
        v.extend_from_slice(&u32b(name.len() as u32));
        v.extend_from_slice(name.as_bytes());
        v
    }

    /// None-security handshake; returns once the client's initial
    /// SetPixelFormat / SetEncodings / update request arrived. The caller
    /// decides when to close.
    fn mock_handshake_none(s: &mut TcpStream, w: u16, h: u16, name: &str) {
        s.write_all(b"RFB 003.008\n").unwrap();
        let _cv = read_n(s, 12); // client version
        s.write_all(&[1, 1]).unwrap(); // one security type: None
        let choice = read_n(s, 1);
        assert_eq!(choice[0], 1);
        s.write_all(&u32b(0)).unwrap(); // SecurityResult OK (3.8)
        let init = read_n(s, 1);
        assert_eq!(init[0], 1);
        s.write_all(&mock_server_init(w, h, name)).unwrap();
        let _pf = read_n(s, 20); // SetPixelFormat (ignored)
        let enc_head = read_n(s, 4);
        let n = u16::from_be_bytes([enc_head[2], enc_head[3]]) as usize;
        let _body = read_n(s, n * 4); // SetEncodings (ignored)
        let _ur = read_n(s, 10); // FramebufferUpdateRequest (ignored)
    }

    /// 3.8 handshake that always rejects VNC authentication (with reason).
    fn mock_reject_auth(s: &mut TcpStream) {
        s.write_all(b"RFB 003.008\n").unwrap();
        let _cv = read_n(s, 12);
        s.write_all(&[1, 2]).unwrap(); // one security type: VNC auth
        let choice = read_n(s, 1);
        assert_eq!(choice[0], 2);
        s.write_all(&[0x5Au8; 16]).unwrap(); // challenge
        let _resp = read_n(s, 16); // response (rejected regardless)
        s.write_all(&u32b(1)).unwrap(); // SecurityResult: failed
        let reason = b"mock rejection";
        s.write_all(&u32b(reason.len() as u32)).unwrap();
        s.write_all(reason).unwrap();
    }

    /// Collect net events until `pred` matches plus a grace window (or the
    /// total deadline passes).
    fn collect_events(
        rx: &std::sync::mpsc::Receiver<NetEvent>,
        total: Duration,
        grace: Duration,
        pred: impl Fn(&NetEvent) -> bool,
    ) -> Vec<NetEvent> {
        let start = Instant::now();
        let mut events = Vec::new();
        let mut matched_at: Option<Instant> = None;
        loop {
            let now = Instant::now();
            if now.saturating_duration_since(start) > total {
                break;
            }
            let timeout = match matched_at {
                Some(m) => {
                    let end = m.checked_add(grace).unwrap_or(m);
                    let remain = end.saturating_duration_since(now);
                    if remain.is_zero() {
                        break;
                    }
                    remain.min(Duration::from_millis(50))
                }
                None => Duration::from_millis(50),
            };
            match rx.recv_timeout(timeout) {
                Ok(ev) => {
                    if matched_at.is_none() && pred(&ev) {
                        matched_at = Some(now);
                    }
                    events.push(ev);
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                    if matched_at.is_some() {
                        break; // grace window elapsed without new events
                    }
                }
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
        events
    }

    fn shutdown(handle: NetHandle) {
        handle.send(NetCommand::Disconnect);
        handle.send(NetCommand::Quit);
    }

    /// A server that hands up then vanishes must produce exactly ONE
    /// Disconnected event for the UI (not one per poll-error path) and no
    /// reconnect scheduling when auto-reconnect is off.
    #[test]
    fn disconnect_emits_single_event_without_auto_reconnect() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            if let Ok((mut s, _)) = listener.accept() {
                mock_handshake_none(&mut s, 16, 16, "gone");
                // drop => connection closed
            }
        });
        let handle = spawn();
        handle.send(NetCommand::Connect {
            host: "127.0.0.1".into(),
            port,
            password: None,
            auto_reconnect: false,
        });
        let events = collect_events(
            &handle.event_rx,
            Duration::from_secs(4),
            Duration::from_millis(300),
            |e| matches!(e, NetEvent::Disconnected { .. }),
        );
        shutdown(handle);
        let connected = events
            .iter()
            .filter(|e| matches!(e, NetEvent::Connected { .. }))
            .count();
        let disconnected = events
            .iter()
            .filter(|e| matches!(e, NetEvent::Disconnected { .. }))
            .count();
        let waits = events
            .iter()
            .filter(|e| matches!(e, NetEvent::ReconnectWait { .. }))
            .count();
        assert_eq!(connected, 1, "events: {events:?}");
        assert_eq!(disconnected, 1, "duplicate Disconnected event: {events:?}");
        assert_eq!(
            waits, 0,
            "no reconnect scheduling with auto off: {events:?}"
        );
    }

    /// With auto-reconnect on, the first failure must schedule exactly one
    /// ReconnectWait with attempt == 1 (the ~0.5 s first backoff step).
    #[test]
    fn disconnect_schedules_single_reconnect_wait_attempt_one() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            if let Ok((mut s, _)) = listener.accept() {
                mock_handshake_none(&mut s, 16, 16, "gone");
            }
        });
        let handle = spawn();
        handle.send(NetCommand::Connect {
            host: "127.0.0.1".into(),
            port,
            password: None,
            auto_reconnect: true,
        });
        let events = collect_events(
            &handle.event_rx,
            Duration::from_secs(4),
            Duration::from_millis(150),
            |e| matches!(e, NetEvent::ReconnectWait { .. }),
        );
        shutdown(handle);
        let disconnected = events
            .iter()
            .filter(|e| matches!(e, NetEvent::Disconnected { .. }))
            .count();
        assert_eq!(disconnected, 1, "duplicate Disconnected event: {events:?}");
        let wait = events
            .iter()
            .find_map(|e| match e {
                NetEvent::ReconnectWait { attempt, delay_ms } => Some((*attempt, *delay_ms)),
                _ => None,
            })
            .expect("a ReconnectWait must be scheduled");
        assert_eq!(
            wait.0, 1,
            "first retry must be attempt 1 (got {}): {events:?}",
            wait.0
        );
        // R10: the delay must survive the ms-precision channel (the first
        // backoff step is ~0.55 s, which used to truncate to 0 seconds).
        assert!(
            wait.1 >= 500 && wait.1 <= 1000,
            "first backoff must be 500–1000 ms (got {} ms)",
            wait.1
        );
    }

    /// Auth failures retry with backoff while auto-reconnect is on, up to
    /// the R4 give-up limit (5 consecutive failures ≈ 8 s of attempts).
    /// Within the first 3 s the retries must still be happening (≥ 2);
    /// the counter logic itself is pinned by the AuthGuard unit tests.
    #[test]
    fn auth_failure_retries_with_backoff_when_auto_reconnect_enabled() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            // Reject up to 8 connections, then keep the listener alive.
            for _ in 0..8 {
                let Ok((mut s, _)) = listener.accept() else {
                    break;
                };
                mock_reject_auth(&mut s);
            }
            std::thread::sleep(Duration::from_secs(10));
        });
        let handle = spawn();
        handle.send(NetCommand::Connect {
            host: "127.0.0.1".into(),
            port,
            password: Some("wrong-password".into()),
            auto_reconnect: true,
        });
        // Collect for 3 s: attempts at ~0 s, ~0.55 s, ~1.65 s, ~3.7 s.
        let events = collect_events(
            &handle.event_rx,
            Duration::from_secs(3),
            Duration::ZERO,
            |_| false,
        );
        shutdown(handle);
        let disconnected = events
            .iter()
            .filter(|e| matches!(e, NetEvent::Disconnected { .. }))
            .count();
        assert!(
            disconnected >= 2,
            "auth failures must keep retrying (got {disconnected} in 3 s): {events:?}"
        );
    }

    /// With auto-reconnect off, a failed auth produces exactly one
    /// Disconnected event and no retries.
    #[test]
    fn auth_failure_stops_after_single_attempt_when_disabled() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for _ in 0..4 {
                let Ok((mut s, _)) = listener.accept() else {
                    break;
                };
                mock_reject_auth(&mut s);
            }
            std::thread::sleep(Duration::from_secs(6));
        });
        let handle = spawn();
        handle.send(NetCommand::Connect {
            host: "127.0.0.1".into(),
            port,
            password: Some("wrong-password".into()),
            auto_reconnect: false,
        });
        let events = collect_events(
            &handle.event_rx,
            Duration::from_millis(1500),
            Duration::from_millis(300),
            |e| matches!(e, NetEvent::Disconnected { .. }),
        );
        shutdown(handle);
        let disconnected = events
            .iter()
            .filter(|e| matches!(e, NetEvent::Disconnected { .. }))
            .count();
        let waits = events
            .iter()
            .filter(|e| matches!(e, NetEvent::ReconnectWait { .. }))
            .count();
        assert_eq!(disconnected, 1, "exactly one failure report: {events:?}");
        assert_eq!(waits, 0, "no retries with auto off: {events:?}");
    }

    /// Raw-rectangle update message: header + RGBA payload.
    fn raw_rect_msg(x: u16, y: u16, w: u16, h: u16, rgba: &[u8]) -> Vec<u8> {
        let mut v = Vec::new();
        v.extend_from_slice(&u16b(x));
        v.extend_from_slice(&u16b(y));
        v.extend_from_slice(&u16b(w));
        v.extend_from_slice(&u16b(h));
        v.extend_from_slice(&u32b(0)); // encoding 0 = Raw (i32 BE)
        v.extend_from_slice(rgba);
        v
    }

    /// End-to-end over the real chain (mock server → ReconnectingSession →
    /// net thread → ping-pong): a full frame followed by a partial rect
    /// must surface in `read_latest` as a *complete composite*. This pins
    /// the dirty-row marking wiring (`handle_event` → `mark_rows`) against
    /// the real `poll_rgba` write path — the unit tests simulate the
    /// writes; this one runs them.
    #[test]
    fn net_thread_publishes_composited_frames_end_to_end() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            if let Ok((mut s, _)) = listener.accept() {
                let _ = s.set_nodelay(true);
                mock_handshake_none(&mut s, 16, 8, "e2e");
                // Update 1: full 16×8 frame, pixel (x, y) = [x, y, 0x77, 255].
                let mut full = Vec::new();
                for y in 0..8u16 {
                    for x in 0..16u16 {
                        full.extend_from_slice(&[x as u8, y as u8, 0x77, 255]);
                    }
                }
                let _ = s.write_all(&update_header(1));
                let _ = s.write_all(&raw_rect_msg(0, 0, 16, 8, &full));
                // Update 2: partial rect, rows 2..4 become green.
                let mut part = Vec::new();
                for _ in 0..2 * 16 {
                    part.extend_from_slice(&[0x11, 0xEE, 0x22, 255]);
                }
                let _ = s.write_all(&update_header(1));
                let _ = s.write_all(&raw_rect_msg(0, 2, 16, 2, &part));
                // Hold briefly so both frames are certainly decoded, close.
                std::thread::sleep(Duration::from_millis(500));
                let _ = s.shutdown(std::net::Shutdown::Both);
            }
        });
        let handle = spawn();
        handle.send(NetCommand::Connect {
            host: "127.0.0.1".into(),
            port,
            password: None,
            auto_reconnect: false,
        });
        // Wait until both frames have been published.
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut frame_count = 0;
        while Instant::now() < deadline && frame_count < 2 {
            match handle.frame_rx.recv_timeout(Duration::from_millis(100)) {
                Ok(_) => frame_count += 1,
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                Err(_) => {}
            }
        }
        let fb = handle.fb.clone();
        shutdown(handle);
        assert!(frame_count >= 2, "expected both frames published");
        let mut guard = fb.lock().unwrap();
        let (meta, buf) = guard.read_latest().expect("a frame");
        assert_eq!((meta.width, meta.height), (16, 8));
        assert_eq!(buf.len(), 16 * 8 * 4);
        // Row 0 (from the full frame): [x, y=0, 0x77, 255].
        assert_eq!(&buf[0..4], &[0, 0, 0x77, 255]);
        assert_eq!(&buf[15 * 4..15 * 4 + 4], &[15, 0, 0x77, 255]);
        // Rows 2..3 (partial rect): the green fill — composed over the
        // full frame, not replacing it.
        for row in 2..4 {
            for col in 0..16 {
                let at = (row * 16 + col) * 4;
                assert_eq!(
                    &buf[at..at + 4],
                    &[0x11, 0xEE, 0x22, 255],
                    "row {row} col {col}"
                );
            }
        }
        // Row 4 (never touched by the partial): still the full frame.
        let at = 4 * 16 * 4;
        assert_eq!(&buf[at..at + 4], &[0, 4, 0x77, 255]);
        // Row 7 (last row, untouched): [x, 7, 0x77, 255].
        let at = 7 * 16 * 4 + 15 * 4;
        assert_eq!(&buf[at..at + 4], &[15, 7, 0x77, 255]);
    }

    /// R2: a connected but silent server must be probed with a tiny
    /// non-incremental `FramebufferUpdateRequest` (1×1 at 0,0) once the
    /// idle-ping interval elapses, so a half-open connection is detected
    /// via the protocol core's idle timer instead of never.
    #[test]
    fn idle_silence_triggers_non_incremental_ping() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();

        // Server: handshake, then record every update request it receives.
        let (req_tx, req_rx) = std::sync::mpsc::channel::<(bool, u16, u16, u16, u16)>();
        std::thread::spawn(move || {
            if let Ok((mut s, _)) = listener.accept() {
                let _ = s.set_nodelay(true);
                mock_handshake_none(&mut s, 16, 16, "silent");
                let _ = s.set_read_timeout(Some(Duration::from_secs(8)));
                let mut msg = [0u8; 10];
                loop {
                    match s.read_exact(&mut msg) {
                        Ok(()) if msg[0] == 3 => {
                            let be = |a: usize, b: usize| u16::from_be_bytes([msg[a], msg[b]]);
                            let _ =
                                req_tx.send((msg[1] == 1, be(2, 3), be(4, 5), be(6, 7), be(8, 9)));
                        }
                        Ok(_) => continue,
                        Err(_) => break,
                    }
                }
            }
        });

        // Net thread with a 300 ms idle-ping interval (production: 60 s).
        let handle = spawn_with_idle_ping(Duration::from_millis(300));
        handle.send(NetCommand::Connect {
            host: "127.0.0.1".into(),
            port,
            password: None,
            auto_reconnect: false,
        });

        // The handshake's initial full-screen request is consumed by the
        // mock; wait for a *probe*: non-incremental, 1×1 at (0,0).
        let deadline = Instant::now() + Duration::from_secs(6);
        let mut probe = None;
        while Instant::now() < deadline && probe.is_none() {
            match req_rx.recv_timeout(Duration::from_millis(100)) {
                Ok(req @ (false, 0, 0, 1, 1)) => probe = Some(req),
                Ok(_) => {} // other requests (shouldn't occur) are ignored
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            }
        }
        shutdown(handle);
        assert!(
            probe.is_some(),
            "a non-incremental 1x1 (0,0) idle probe must be sent after silence"
        );
    }
}
