# rfb-protocol

GUI-independent RFB (VNC) client protocol core for GlintVNC for Linux.

Implements the RFB 3.3 / 3.7 / 3.8 handshakes, the None and VNC
authentication security types (DES written from scratch in safe Rust with
known test vectors) and the framebuffer encodings Raw, CopyRect, RRE,
Hextile, ZRLE and Tight (fill / basic-copy / palette / gradient), plus the
pseudo-encodings DesktopSize, LastRect, LEDState and Cursor.

## Public API

```text
Config                host, port, password, connect_timeout, idle_timeout, max_pixels
Session               single connection
ReconnectingSession   auto-reconnect wrapper + framebuffer that survives disconnects
Event                 Connected / Frame / DesktopSize / Cursor / Bell /
                      ClipboardText / Disconnected / ReconnectWait
Rect                  rectangle in framebuffer coordinates
Error                 thiserror-free manual error type
next_backoff()        0.5 s → 30 s exponential backoff with deterministic jitter
vnc_auth_response()   VNC challenge/response (exposed for interop tests)
```

`ReconnectingSession::poll_rgba(timeout, fb)` is the entry point the
application's net thread drives. It owns the framebuffer internally,
copies every decoded rectangle into the caller's RGBA slice (clipped to
its length; full `min(len)` copy on resize and after reconnects) and keeps
the last frame across disconnects so the UI can keep showing the previous
screen until the reconnected server overwrites it.

## Safety / robustness contract

* `#![forbid(unsafe_code)]`; no `unwrap`/`expect`/`panic!`/direct indexing
  on network data — bounds-checked helpers return `Err` instead.
* Framebuffer limited to `Config::max_pixels` (app default: 16 Mpx).
* 128 MiB per framebuffer update: every socket byte *and* every zlib
  decompressed byte is charged to a rolling budget; zlib streams are fed
  at most the rectangle's compressed length and cut off when the output
  exceeds the budget (`take(limit+1)` semantics).
* All rectangle geometry is validated (rect-in-screen, CopyRect source,
  hextile subrectangles, ZRLE/Tight palette indices, run lengths).
* TCP_NODELAY; connect bounded by `connect_timeout`, reads/writes by
  `idle_timeout` (fires when an outstanding update request gets no data).
* Hostile input (truncated updates, corrupt zlib, out-of-screen rects,
  oversized clipboards) is always `Err`, never a panic.

## Deliberate limitations

* **Tight JPEG rectangles** are reported as `Error::Unsupported` — a JPEG
  rectangle cannot be skipped without desynchronising the stream, so the
  connection is dropped and the reconnect wrapper recovers (covered by a
  test that asserts the exact error).
* **Cursor pseudo-encoding is implemented but not requested** in
  SetEncodings: the application renders the cursor the server paints into
  the framebuffer (see glintvnc-app `net.rs`); requesting Cursor would
  stop that while the app has no local cursor rendering. The decoder is
  exercised by a test that sends the rectangle unsolicited.
* Clipboard text is ISO 8859-1 as per the RFB spec; characters above
  U+00FF become `?` (both directions).
* Name resolution happens synchronously before the TCP connect timeout
  budget starts (std has no async resolver).

## Dependencies

* `flate2` (pure-Rust `rust_backend`, i.e. `miniz_oxide`) — zlib inflate is
  required by ZRLE and Tight and std has no zlib. The low-level
  `flate2::Decompress` streaming API is used so compressed-input
  accounting per rectangle is exact, which the buffered reader wrappers
  cannot provide. `miniz_oxide` is safe Rust, keeping the crate inside
  `#![forbid(unsafe_code)]`.

No other dependencies (error type and DES are hand-written).

## Tests

`cargo test -p rfb-protocol` runs

* unit tests: DES vectors (d3des interop set, Grabbe worked example,
  all-zero teaching vector), VNC key derivation, pixel-format conversion
  (CPIXEL modes, endianness), framebuffer blit/copy/resize, backoff shape;
* integration tests against a mock RFB server over real TCP: all three
  handshake versions, VNC auth success/failure, every decoder's pixel
  correctness, zlib stream continuity across rectangles, hostile-input
  handling, the 128 MiB update budget, idle timeouts and the full
  disconnect → backoff → reconnect → resync cycle of
  `ReconnectingSession` (server restart on the same port).
