# GlintVNC for Linux

A lightweight VNC viewer for **Debian 13 (trixie) on x86_64 Linux**, written in Rust.
It is the Linux edition of [GlintVNC](https://github.com/oriyu90/gkintvnc) (the macOS
original by the same author); the protocol core and GUI were rewritten for Linux
(X11/Wayland via winit, egui_glow) with physical-key keyboard mapping for
Japanese/Apple layouts.

- **Author:** Yuki_Orita (折田悠希 / おりたゆうき)
- **License:** MIT — see [LICENSE](LICENSE) for the full text and third-party notices
- **Repository:** https://github.com/oriyu90/gkintvnc (`linux/` directory)
- **Website (macOS + Linux):** https://studio-rizi.pages.dev/projects/gkintvnc/
- **Japanese README:** [README_JA.md](README_JA.md)

> **Security note:** RFB itself is unencrypted — screen contents, input and the
> clipboard travel in plaintext. Use it only on a trusted LAN, or through an
> SSH tunnel / VPN. Passwords are stored only in the OS Secret Service
> (`keyring` service `glintvnc-linux`), never in the config file, logs or
> command line. VNCAuth truncates passwords to 8 characters (per the RFB spec).

## Screenshots

| Profiles | Profile editor |
|---|---|
| ![Profile list](assets/screenshots/profiles.png) | ![Profile editor](assets/screenshots/editor.png) |

## Features

- **RFB 3.3 / 3.7 / 3.8**, security types None and VNCAuth (DES implemented in
  safe Rust); encodings Raw / CopyRect / RRE / Hextile / Tight (including JPEG)
  / ZRLE, plus DesktopSize and LastRect pseudo-encodings.
- **Hostile-server tolerance:** checked arithmetic everywhere, a 128 MiB
  per-update budget and a 16 Mpx framebuffer cap; truncated/malformed streams
  return errors instead of panicking (1278-offset truncation fuzz, 0 panics).
- **Profiles** with per-connection keyboard preset, display scale
  (Fit / 1:1 / Stretch) and auto-reconnect; config at
  `~/.config/glintvnc-linux/config.toml` (`$XDG_CONFIG_HOME` respected).
- **Keyboard:** physical-key position based mapping with five presets
  (`us104`, `uk105`, `jp106`, `apple_jp`, `apple_us`), JIS/Apple special keys,
  user remaps (buttons-only visual picker, key capture, one-tap templates,
  Shift-level `base|shifted` remaps). The 1-key → 2-character echo bug is
  fixed by ordering physical-key handling before text echoes.
- **Clipboard** is always shared bidirectionally while connected (loop-proof).
- **Multiple windows:** "＋新規ウィンドウ" opens another OS window (separate
  process) connected to another server at the same time.
- **Auto-reconnect** with exponential backoff (0.5 s → 30 s) and a full
  resync after reconnecting; authenticated failures stop after 5 attempts.
  `Ctrl+R` or the Refresh button requests a full (non-incremental) update.
- **Modern dark GUI:** profile cards on the disconnected screen, dismissible
  warning banners, state-colored status text.

## Install

```sh
sudo dpkg -i glintvnc-linux_<version>_amd64.deb   # from the GitHub release
# or, from a source checkout:
cargo build --release
./install.sh            # installs to ~/.local (idempotent)
./install.sh --uninstall
```

The `.deb` depends on `libc6 (>= 2.36)`, `libdbus-1-3`, `libx11-6`,
`libxkbcommon0`, `libwayland-client0`, `libgl1`, `libegl1`. An AppImage is
attached to each GitHub release as well.

## Command line

```sh
glintvnc-app --help                  # usage
glintvnc-app --version               # version
glintvnc-app --profile office --connect
```

## Build from source

Requires Rust (stable, see `rust-toolchain.toml`), `pkg-config` and
`libdbus-1-dev` (X11/Wayland/GL libraries are `dlopen`ed at runtime):

```sh
bash scripts/check.sh                # fmt, check, tests, clippy -D warnings
cargo build --release
SKIP_BUILD=1 ./packaging/build-deb.sh
SKIP_BUILD=1 ./packaging/build-appimage.sh
```

A mock RFB server for smoke tests lives at `tests/mock_rfb.py`
(`python3 tests/mock_rfb.py 15900`, then connect a profile to
`127.0.0.1:15900` with no password).

## Workspace layout

| Crate | Role |
|---|---|
| `crates/rfb-protocol` | Safe-Rust RFB core (`#![forbid(unsafe_code)]`): handshake, auth, all decoders, reconnect session |
| `crates/glintvnc-app` | winit + egui_glow GUI, profiles, keymap, clipboard sync, net thread |

## Known limitations

- Tight **gradient** filter rectangles are not decoded (the connection is
  dropped and auto-reconnects); Tight JPEG is supported.
- Japanese IME composition is not fully supported (unicode keysym fallback).
- Clipboard text is sent as UTF-8 and received as UTF-8 when valid
  (falling back to Latin-1), so Japanese text survives on modern
  servers (x11vnc, macOS Screen Sharing); strict Latin-1-only servers
  will mangle non-Latin-1 text.
- The server-painted cursor is shown; the Cursor pseudo-encoding is not
  requested.
- Wayland-native sessions work through XWayland (winit/glutin GLX/EGL).
- TLS / VeNCrypt / ARD security types are not supported (fail closed).

## Support

Bug reports and announcements: [Discord](https://discord.gg/x7KXhNTD8M) ·
[GitHub](https://github.com/oriyu90/gkintvnc/issues) ·
[X](https://x.com/InovateofRIZI) · [Studio Rizi](https://studio-rizi.pages.dev/)
