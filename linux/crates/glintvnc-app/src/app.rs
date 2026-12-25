//! egui application state and UI: profile management, connection screen,
//! framebuffer view, pointer/keyboard input and clipboard sync.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use egui::{
    pos2, vec2, Color32, ComboBox, Context, Layout, PointerButton, Rect, RichText, ScrollArea,
    Sense, TextureHandle, TextureOptions, Ui, UiBuilder, Vec2,
};
use winit::keyboard::{KeyCode, ModifiersState};

use crate::keymap::{Keymap, KeymapConfig};
use crate::net::{NetCommand, NetEvent, NetHandle};
use crate::profile::{ConfigFile, DisplayScale, Profile};
use crate::secrets::PasswordStore;
use crate::ui_theme::{ACCENT, CARD_BG, ERROR_RED, OK_GREEN, PANEL_BG, WARN_BG};
use crate::view::{self, pointer_bit, ViewTransform, WheelState};

/// egui modifiers from a winit ModifiersState.
pub fn to_egui_modifiers(m: ModifiersState) -> egui::Modifiers {
    egui::Modifiers {
        alt: m.alt_key(),
        ctrl: m.control_key(),
        shift: m.shift_key(),
        mac_cmd: false,
        command: m.super_key(),
    }
}

/// Draw text lines centered (both axes) in the remaining rect.
/// (egui layouts shrink-to-fit here, so paint directly at the rect center.)
fn centered_lines(ui: &mut Ui, lines: &[(String, egui::FontId, Color32)]) {
    let avail = ui.available_rect_before_wrap();
    ui.allocate_rect(avail, Sense::hover());
    let center = avail.center();
    let heights: Vec<f32> = lines.iter().map(|(_, f, _)| f.size * 1.6).collect();
    let total: f32 = heights.iter().sum();
    let mut y = center.y - total / 2.0;
    for ((text, font, color), h) in lines.iter().zip(&heights) {
        ui.painter().text(
            pos2(center.x, y + h / 2.0),
            egui::Align2::CENTER_CENTER,
            text,
            font.clone(),
            *color,
        );
        y += h;
    }
}

/// How often the system clipboard is polled for local→server sync while
/// connected. 100 ms keeps copy→remote latency imperceptible without
/// querying the X11/Wayland selection on every vsync frame; focus regain
/// and Ctrl+C/V poll immediately (see `on_focus_gained`).
const CLIPBOARD_POLL_INTERVAL: Duration = Duration::from_millis(100);

/// Clipboard synchronization with loop prevention, multi-connection
/// aware.
///
/// The clipboard is **always shared** while connected (there is no
/// per-profile opt-out): local copies are forwarded to the server by the
/// periodic poll in `App::poll_system_clipboard`, and server copies are
/// applied to the local clipboard (`NetEvent::ClipboardText`).
///
/// Multiple windows are separate *processes*, each with its own
/// `ClipboardSync`, sharing only the OS clipboard. Convergence rule
/// ("latest event wins, everywhere"): every process propagates the OS
/// clipboard to its server whenever it differs from what that server is
/// already known to have (`known`), and server arrivals are *always*
/// applied to the OS clipboard — even when the text equals `known`,
/// because another window may have changed the OS clipboard in between
/// (suppressing the re-apply was the old multi-connection divergence
/// bug: a text copied twice on different servers, or re-copied after an
/// intervening change, never reached the other servers). Loop
/// prevention needs only the single `known` value: we never send a
/// text to a server that already has it.
pub struct ClipboardSync {
    pub enabled: bool,
    /// Last text this connection's server is known to already have:
    /// either pushed by us (`on_local`) or received from it
    /// (`on_server`). Reset on (re)connect (`clear`) so a fresh
    /// connection immediately syncs the current OS clipboard.
    known: Option<String>,
}

impl ClipboardSync {
    pub fn new(enabled: bool) -> ClipboardSync {
        ClipboardSync {
            enabled,
            known: None,
        }
    }

    pub fn clear(&mut self) {
        self.known = None;
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
    }

    /// Local copy → server. Returns Some(text) when it should be sent
    /// (i.e. the server does not already have exactly this text).
    pub fn on_local(&mut self, text: &str) -> Option<String> {
        if !self.enabled || text.is_empty() {
            return None;
        }
        if self.known.as_deref() == Some(text) {
            return None;
        }
        self.known = Some(text.to_string());
        log::info!("clipboard → server (len={})", text.len());
        Some(text.to_string())
    }

    /// Server copy → local clipboard. Always returns Some(text) (the
    /// caller places it on the system clipboard): the arrival is the
    /// latest clipboard event and must win over whatever the OS
    /// clipboard currently holds, even if the text matches `known`.
    /// Applying identical text is harmless (and loop-free: the poll
    /// will see `known == text` and not send it back).
    pub fn on_server(&mut self, text: &str) -> Option<String> {
        if !self.enabled || text.is_empty() {
            return None;
        }
        self.known = Some(text.to_string());
        log::info!("clipboard ← server (len={})", text.len());
        Some(text.to_string())
    }
}

/// System clipboard wrapper (arboard), created lazily.
///
/// Two backends are kept because a single arboard instance picks its
/// backend once at creation (Wayland data-control when `WAYLAND_DISPLAY`
/// is set, X11 otherwise) and a backend that cannot read the *current*
/// selection owner then fails forever, silently: e.g. on a Wayland
/// session the Wayland backend may be unable to read selections owned
/// in ways the compositor restricts, while the X11 (XWayland) backend
/// can — and vice versa on X11-only sessions. Reads try the backend
/// that last succeeded first, then the other; writes go to the last
/// successful backend (falling back to the primary). Empty/error reads
/// also recreate a stale instance once before giving up.
pub struct SystemClipboard {
    /// Backend as created by arboard with the ambient environment.
    primary: Option<arboard::Clipboard>,
    /// X11 backend created with `WAYLAND_DISPLAY` temporarily removed
    /// (arboard would otherwise pick the Wayland backend). Lets the
    /// XWayland selection act as a fallback on Wayland sessions.
    x11: Option<arboard::Clipboard>,
    /// Which backend last read/wrote successfully (`true` = x11).
    prefer_x11: bool,
    /// Consecutive polls where every backend failed/empty. Instances are
    /// recreated after a streak (a compositor restart can stale them),
    /// but not on every empty poll.
    fail_streak: u32,
}

impl SystemClipboard {
    pub fn new() -> SystemClipboard {
        SystemClipboard {
            primary: None,
            x11: None,
            prefer_x11: false,
            fail_streak: 0,
        }
    }

    fn primary_clip(&mut self) -> Option<&mut arboard::Clipboard> {
        if self.primary.is_none() {
            self.primary = arboard::Clipboard::new().ok();
        }
        self.primary.as_mut()
    }

    fn x11_clip(&mut self) -> Option<&mut arboard::Clipboard> {
        if self.x11.is_none() {
            std::env::var_os("DISPLAY")?; // no X11/XWayland to fall back to
                                          // SAFETY of the env juggling: edition 2021, `remove_var` is
                                          // a safe fn; the variable is restored before returning and
                                          // no code here spawns a child process in between.
            let saved = std::env::var_os("WAYLAND_DISPLAY");
            std::env::remove_var("WAYLAND_DISPLAY");
            let created = arboard::Clipboard::new().ok();
            if let Some(v) = saved {
                std::env::set_var("WAYLAND_DISPLAY", v);
            }
            self.x11 = created;
        }
        self.x11.as_mut()
    }

    pub fn set_text(&mut self, text: &str) {
        // Write to the backend that has been reading successfully (it is
        // the one the local apps actually see); try the other on error.
        for use_x11 in [self.prefer_x11, !self.prefer_x11] {
            let clip = if use_x11 {
                self.x11_clip()
            } else {
                self.primary_clip()
            };
            if let Some(c) = clip {
                if c.set_text(text.to_string()).is_ok() {
                    self.prefer_x11 = use_x11;
                    return;
                }
            }
        }
        log::debug!("clipboard set_text failed on all backends");
    }

    pub fn get_text(&mut self) -> Option<String> {
        for use_x11 in [self.prefer_x11, !self.prefer_x11] {
            let result = {
                let clip = if use_x11 {
                    self.x11_clip()
                } else {
                    self.primary_clip()
                };
                clip.and_then(|c| c.get_text().ok())
            };
            if result.is_some() {
                if self.prefer_x11 != use_x11 {
                    log::debug!(
                        "clipboard read via {} backend",
                        if use_x11 { "X11" } else { "primary" }
                    );
                }
                self.prefer_x11 = use_x11;
                self.fail_streak = 0;
                return result;
            }
        }
        // Both backends failed/empty. After a streak, drop the instances
        // so the next poll recreates them (a compositor restart can
        // stale a cached instance); a merely empty clipboard just
        // retries the same instances next poll.
        self.fail_streak += 1;
        if self.fail_streak >= 10 {
            self.primary = None;
            self.x11 = None;
            self.fail_streak = 0;
        }
        None
    }
}

/// Connection state machine shown in the UI.
#[derive(Clone, Debug)]
pub enum ConnState {
    Disconnected,
    Connecting,
    Connected {
        width: u32,
        height: u32,
        name: String,
    },
    /// Auto-reconnect pending: attempt no., next retry instant and the
    /// scheduled delay in **milliseconds** (fractional display, R10).
    ReconnectWait {
        attempt: u32,
        retry_at: Instant,
        delay_ms: u64,
    },
}

/// Format milliseconds as fractional seconds ("0.6", never "0" for a
/// sub-second backoff — DEBUG_REPORT R10).
fn fmt_secs_fractional(ms: u64) -> String {
    format!("{:.1}", ms as f64 / 1000.0)
}

/// Pending profile editor state.
#[derive(Clone)]
pub struct Editor {
    pub open: bool,
    pub is_new: bool,
    pub index: Option<usize>,
    pub draft: Profile,
    pub password: String,
    pub error: Option<String>,
    /// Physical key chosen in the visual keyboard picker (GUI assignment).
    /// Clicking a target button applies `apply_remap` for this key.
    pub selected_physical: Option<String>,
    /// Visual picker "Shift割当モード": the next target click sets the
    /// Shift level (`base|shifted`) instead of the base level.
    pub shift_mode: bool,
}

impl Editor {
    /// Key-capture: fill remap row `row`'s physical key with `code`.
    /// Returns `false` when the row does not exist (stale capture index).
    pub fn capture_physical_key(&mut self, row: usize, code: KeyCode) -> bool {
        match self.draft.remaps.get_mut(row) {
            Some(pair) => {
                pair.0 = crate::keymap::key_code_name(code);
                self.selected_physical = Some(pair.0.clone());
                true
            }
            None => false,
        }
    }
}

/// Per-row remap validation: (physical name known, target keysym known).
/// Invalid rows are merely highlighted in the editor; at runtime they are
/// skipped by `Keymap::new` with the existing warning banner.
/// Rows of the visual keyboard picker: (row label, physical keys).
/// Buttons-only assignment: pick a key here, then pick a target below.
fn visual_keyboard_rows() -> &'static [(&'static str, &'static [KeyCode])] {
    &[
        (
            "数字",
            &[
                KeyCode::Digit1,
                KeyCode::Digit2,
                KeyCode::Digit3,
                KeyCode::Digit4,
                KeyCode::Digit5,
                KeyCode::Digit6,
                KeyCode::Digit7,
                KeyCode::Digit8,
                KeyCode::Digit9,
                KeyCode::Digit0,
                KeyCode::Minus,
                KeyCode::Equal,
                KeyCode::Backquote,
            ],
        ),
        (
            "上段",
            &[
                KeyCode::KeyQ,
                KeyCode::KeyW,
                KeyCode::KeyE,
                KeyCode::KeyR,
                KeyCode::KeyT,
                KeyCode::KeyY,
                KeyCode::KeyU,
                KeyCode::KeyI,
                KeyCode::KeyO,
                KeyCode::KeyP,
                KeyCode::BracketLeft,
                KeyCode::BracketRight,
            ],
        ),
        (
            "中段",
            &[
                KeyCode::KeyA,
                KeyCode::KeyS,
                KeyCode::KeyD,
                KeyCode::KeyF,
                KeyCode::KeyG,
                KeyCode::KeyH,
                KeyCode::KeyJ,
                KeyCode::KeyK,
                KeyCode::KeyL,
                KeyCode::Semicolon,
                KeyCode::Quote,
                KeyCode::Backslash,
            ],
        ),
        (
            "下段",
            &[
                KeyCode::KeyZ,
                KeyCode::KeyX,
                KeyCode::KeyC,
                KeyCode::KeyV,
                KeyCode::KeyB,
                KeyCode::KeyN,
                KeyCode::KeyM,
                KeyCode::Comma,
                KeyCode::Period,
                KeyCode::Slash,
            ],
        ),
        (
            "修飾キー",
            &[
                KeyCode::CapsLock,
                KeyCode::ShiftLeft,
                KeyCode::ShiftRight,
                KeyCode::ControlLeft,
                KeyCode::ControlRight,
                KeyCode::AltLeft,
                KeyCode::AltRight,
                KeyCode::SuperLeft,
                KeyCode::SuperRight,
                KeyCode::Space,
                KeyCode::Tab,
                KeyCode::Backspace,
                KeyCode::Enter,
            ],
        ),
        (
            "JIS・かな",
            &[
                KeyCode::IntlYen,
                KeyCode::IntlRo,
                KeyCode::IntlBackslash,
                KeyCode::Convert,
                KeyCode::NonConvert,
                KeyCode::KanaMode,
                KeyCode::Lang3,
                KeyCode::Lang4,
                KeyCode::Lang5,
            ],
        ),
        (
            "機能・移動",
            &[
                KeyCode::Escape,
                KeyCode::F1,
                KeyCode::F2,
                KeyCode::F3,
                KeyCode::F4,
                KeyCode::F5,
                KeyCode::F6,
                KeyCode::F7,
                KeyCode::F8,
                KeyCode::F9,
                KeyCode::F10,
                KeyCode::F11,
                KeyCode::F12,
                KeyCode::Delete,
                KeyCode::Home,
                KeyCode::End,
                KeyCode::PageUp,
                KeyCode::PageDown,
                KeyCode::ArrowLeft,
                KeyCode::ArrowUp,
                KeyCode::ArrowRight,
                KeyCode::ArrowDown,
            ],
        ),
    ]
}

/// Curated assignment targets for the visual picker, grouped by role:
/// (group label, [(button label, keysym name)]). Names reach
/// `parse_keysym` at runtime; every entry is unit-tested.
const VISUAL_TARGET_GROUPS: &[(&str, &[(&str, &str)])] = &[
    (
        "修飾キー",
        &[
            ("Ctrl (左)", "ctrl_l"),
            ("Ctrl (右)", "control_r"),
            ("Alt/⌥ (左)", "alt_l"),
            ("Alt/⌥ (右)", "alt_r"),
            ("⌘/Win (左)", "super_l"),
            ("⌘/Win (右)", "super_r"),
            ("Shift (左)", "shift_l"),
            ("Shift (右)", "shift_r"),
        ],
    ),
    (
        "編集・移動",
        &[
            ("Caps Lock", "caps_lock"),
            ("Esc", "escape"),
            ("Tab", "tab"),
            ("Backspace", "backspace"),
            ("Delete", "delete"),
            ("Enter", "return"),
            ("Space", "space"),
        ],
    ),
    (
        "JIS・かな・記号",
        &[
            ("無変換", "muhenkan"),
            ("変換", "henkan"),
            ("かな", "hiragana_katakana"),
            ("英数", "eisu"),
            ("半角/全角", "zenkaku_hankaku"),
            ("¥", "yen"),
            ("\\", "backslash"),
            ("@", "at"),
        ],
    ),
    ("テンキー", &[("テンキーEnter", "kp_enter")]),
];

/// Short display label for a remap target value ("ctrl_l|alt_l" → "ctrl_l",
/// "0xffe3" → "control_l", "2|at" → "2"). Used to annotate remapped keys
/// in the visual picker and the selected-key status line.
fn remap_short_label(target: &str) -> String {
    match crate::keymap::parse_remap_value(target) {
        Some((base, shifted)) => {
            let label = crate::keymap::keysyms::name_of(base)
                .map(|s| s.to_string())
                .unwrap_or_else(|| match char::from_u32(base) {
                    Some(c) if base <= 0xff && !c.is_control() => c.to_string(),
                    _ => format!("0x{base:x}"),
                });
            match shifted {
                Some(s) => format!(
                    "{label}|{}",
                    crate::keymap::keysyms::name_of(s)
                        .map(|n| n.to_string())
                        .unwrap_or_else(|| format!("0x{s:x}"))
                ),
                None => label,
            }
        }
        None => target.trim().to_string(),
    }
}

/// A titled card section in the profile editor: grouped frame with a
/// strong heading, used to give the settings screen a spacious, modern
/// structure instead of one dense form.
fn editor_section(ui: &mut Ui, title: &str, add: impl FnOnce(&mut Ui)) {
    egui::Frame::group(ui.style()).show(ui, |ui| {
        ui.label(RichText::new(title).strong().size(15.0));
        ui.add_space(6.0);
        add(ui);
    });
    ui.add_space(6.0);
}

/// Framed, dismissible warning banner. Returns true when 閉じる was clicked.
/// The close button sits on its own line so long messages wrap cleanly
/// inside the frame instead of clipping the button at the bottom edge.
fn warning_banner(ui: &mut Ui, prefix: &str, text: &str) -> bool {
    let mut closed = false;
    egui::Frame::new()
        .fill(WARN_BG)
        .corner_radius(crate::ui_theme::rounding(8))
        .inner_margin(egui::Margin::symmetric(12, 8))
        .show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                if !prefix.is_empty() {
                    ui.label(
                        RichText::new(prefix)
                            .strong()
                            .color(crate::ui_theme::WARN_AMBER),
                    );
                }
                ui.label(RichText::new(text.to_string()).color(Color32::from_rgb(240, 214, 150)));
            });
            ui.with_layout(Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .small_button("閉じる")
                    .on_hover_text("この警告を閉じる")
                    .clicked()
                {
                    closed = true;
                }
            });
        });
    ui.add_space(4.0);
    closed
}

fn remap_row_valid(phys: &str, target: &str) -> (bool, bool) {
    (
        crate::keymap::code_from_name(phys).is_some(),
        crate::keymap::parse_remap_value(target).is_some(),
    )
}

/// One display-texture tile (see `view::tile_rects`): only tiles
/// intersecting a dirty rect are re-gathered/re-uploaded per frame.
pub struct FbTile {
    rect: (u32, u32, u32, u32),
    tex: Option<TextureHandle>,
}

pub struct App {
    pub ctx: Context,
    pub net: NetHandle,
    pub store: PasswordStore,
    pub cfg: ConfigFile,
    pub conn: ConnState,
    pub keymap: Option<Keymap>,
    pub keymap_warnings: Vec<String>,
    pub active_profile: Option<String>,
    /// Display scale chosen for the active session.
    pub scale: DisplayScale,
    pub view: Option<ViewTransform>,
    /// Currently sent pointer button mask.
    pointer_mask: u8,
    last_sent_pos: Option<(u16, u16, u8)>,
    pub wheel: WheelState,
    /// Accumulated wheel delta (points) this frame, fed from winit.
    wheel_delta: Vec2,
    pub clipboard: ClipboardSync,
    pub sys_clip: SystemClipboard,
    /// Last system-clipboard poll instant (throttles `poll_system_clipboard`).
    last_clip_poll: Option<Instant>,
    /// Tiled display textures for the current framebuffer size.
    tiles: Vec<FbTile>,
    tile_dims: (u32, u32),
    /// A frame notification was received and not yet uploaded.
    fb_dirty: bool,
    pub editor: Option<Editor>,
    /// Remap row currently waiting for a key press in the profile editor
    /// (「記録」 armed). The next physical key press fills that row's
    /// physical key and is consumed (editor is modal). Cleared whenever the
    /// editor closes or a key is captured.
    pub capturing_remap_row: Option<usize>,
    pub warnings: VecDeque<String>,
    pub last_error: Option<String>,
    pub secrets_warning: Option<String>,
    /// egui events accumulated between frames (translated from winit).
    pub egui_events: Vec<egui::Event>,
    /// One-shot echo guard: set when a physical press was forwarded to the
    /// remote keymap; the *next* winit text event (KeyEvent.text, which
    /// belongs to that same press) is then not sent to the server again.
    /// This is the layer that fixes the 1文字→2文字 bug when the local
    /// layout differs from the preset (the echoed character doesn't match
    /// the sent keysym, so keymap-level matching alone cannot suppress it).
    /// IME commits do not consume/set this flag.
    suppress_next_text_echo: bool,
    /// Child instance spawned by 「＋新規ウィンドウ」: never persists the
    /// config file, so parallel windows cannot overwrite each other's
    /// settings with a stale in-memory copy.
    pub child_window: bool,
    /// Passwords typed but not yet stored (session-only fallback).
    session_passwords: std::collections::HashMap<String, String>,
    pub quit_requested: bool,
    pub redraw_requested: bool,
    pub scale_factor: f32,
}

impl App {
    /// Build the app from a loaded config. `main` loads the config before
    /// creating the window so the saved window size can be restored at
    /// startup; this avoids loading the file twice.
    pub fn with_config(
        ctx: Context,
        net: NetHandle,
        store: PasswordStore,
        mut cfg: ConfigFile,
        warnings: Vec<String>,
    ) -> App {
        let secrets_warning = store.warning();
        if cfg.selected_profile().is_none() {
            cfg.selected = cfg.profiles.first().map(|p| p.name.clone());
        }
        App {
            ctx,
            net,
            store,
            cfg,
            conn: ConnState::Disconnected,
            keymap: None,
            keymap_warnings: Vec::new(),
            active_profile: None,
            scale: DisplayScale::Fit,
            view: None,
            pointer_mask: 0,
            last_sent_pos: None,
            wheel: WheelState::default(),
            wheel_delta: Vec2::ZERO,
            clipboard: ClipboardSync::new(true),
            sys_clip: SystemClipboard::new(),
            last_clip_poll: None,
            tiles: Vec::new(),
            tile_dims: (0, 0),
            fb_dirty: false,
            editor: None,
            capturing_remap_row: None,
            warnings: warnings.into_iter().collect(),
            last_error: None,
            secrets_warning,
            egui_events: Vec::new(),
            suppress_next_text_echo: false,
            child_window: false,
            session_passwords: std::collections::HashMap::new(),
            quit_requested: false,
            redraw_requested: true,
            scale_factor: 1.0,
        }
    }

    /// Record the current window size (logical points) so it is persisted with
    /// the next config save (on exit). Logical points keep the saved size
    /// independent of the monitor DPI it was captured on.
    pub fn set_window_size_points(&mut self, size: [f32; 2]) {
        self.cfg.window_size = Some(crate::profile::window_size_to_saved(size));
    }

    pub fn push_warning(&mut self, w: String) {
        self.warnings.push_back(w);
        while self.warnings.len() > 4 {
            self.warnings.pop_front();
        }
    }

    // -----------------------------------------------------------------------
    // Input from winit
    // -----------------------------------------------------------------------

    /// A physical key was pressed/released. Feeds both egui and the VNC
    /// keymap (unless a text widget has focus).
    pub fn on_key(
        &mut self,
        code: KeyCode,
        pressed: bool,
        modifiers: ModifiersState,
        repeat: bool,
        egui_key: Option<egui::Key>,
        egui_phys: Option<egui::Key>,
    ) {
        // egui widgets (TextEdits etc.)
        if let Some(k) = egui_key {
            self.egui_events.push(egui::Event::Key {
                key: k,
                physical_key: egui_phys,
                pressed,
                repeat,
                modifiers: to_egui_modifiers(modifiers),
            });
        }

        let connected = matches!(self.conn, ConnState::Connected { .. });
        if !connected || self.keymap.is_none() {
            return;
        }
        // Don't hijack keys while the user edits text in our own UI.
        let widget_focused = self.ctx.memory(|m| m.focused().is_some());
        if widget_focused {
            // Stuck-key guard: a key pressed on the canvas whose release
            // lands after focus moved into a widget would otherwise stay
            // tracked as pressed in the keymap (the remote side keeps the
            // key down). Forward the release so it can never get stuck.
            if !pressed {
                if let Some(keymap) = self.keymap.as_mut() {
                    for (keysym, down) in keymap.handle_key(code, false, modifiers) {
                        self.net.send(NetCommand::SendKeysym { keysym, down });
                    }
                }
            }
            return;
        }

        // Ctrl+R: full refresh (non-incremental update request). Intercepted
        // before the keymap so the remote never sees it.
        if pressed && modifiers.control_key() && code == KeyCode::KeyR {
            self.net.send(NetCommand::RequestFullRefresh);
            self.redraw_requested = true;
            return;
        }

        // Ctrl+C / Ctrl+V: push the local clipboard to the server first so a
        // remote paste gets the local text (standard VNC behaviour).
        if pressed && modifiers.control_key() && matches!(code, KeyCode::KeyC | KeyCode::KeyV) {
            self.push_local_clipboard();
        }

        let Some(keymap) = self.keymap.as_mut() else {
            return;
        };
        let mut sent_any = false;
        for (keysym, down) in keymap.handle_key(code, pressed, modifiers) {
            sent_any = true;
            self.net.send(NetCommand::SendKeysym { keysym, down });
        }
        // Arm the one-shot echo guard: winit delivers KeyEvent.text for this
        // press right after the key event (handle_key_event calls on_key
        // first), and that text must not also be sent as unicode keysyms.
        // Auto-repeat presses (handle_key returns nothing for a duplicate,
        // but the key is held) arm it too, so a repeat echo cannot slip in.
        if pressed && (sent_any || keymap.is_pressed(code)) {
            self.suppress_next_text_echo = true;
        }
        self.redraw_requested = true;
    }

    /// Remap key-capture (editor 「記録」): while the profile editor is open
    /// and a remap row is armed, the next physical key **press** fills that
    /// row's physical key and the event is consumed — it must not reach the
    /// egui widgets (the editor is modal) nor the remote keymap. Esc cancels
    /// the capture without assigning. Releases are never captured.
    /// Called from the winit key-event path BEFORE any other handling.
    pub fn capture_key_for_remap(&mut self, code: KeyCode) -> bool {
        if self.editor.is_none() {
            // Stale armed state (editor closed some other way): drop it.
            self.capturing_remap_row = None;
            return false;
        }
        let Some(row) = self.capturing_remap_row else {
            return false;
        };
        if code == KeyCode::Escape {
            self.capturing_remap_row = None;
            self.redraw_requested = true;
            return true; // consumed, nothing assigned
        }
        let applied = self
            .editor
            .as_mut()
            .map(|ed| ed.capture_physical_key(row, code))
            .unwrap_or(false);
        if !applied {
            self.push_warning(format!(
                "リマップ行{}が見つからず記録できませんでした",
                row + 1
            ));
        }
        self.capturing_remap_row = None;
        self.redraw_requested = true;
        true // consumed
    }

    /// Text input from a physical key press (winit `KeyEvent.text`).
    ///
    /// This text is the echo of the press that `on_key` just forwarded to
    /// the remote as a keysym. Sending it as unicode too is exactly the
    /// 1文字→2文字 bug, so when `on_key` armed the echo guard we drop it
    /// for the server (egui widgets still receive it). When the press was
    /// not mapped at all (guard not armed), the text is the only way the
    /// character reaches the remote and is forwarded as unicode.
    pub fn on_text(&mut self, text: &str) {
        self.on_text_inner(text, false);
    }

    /// IME commit text (winit `Ime::Commit`): composed kana/kanji etc. that
    /// has no single physical key, so it is forwarded as unicode keysyms
    /// (subject to the keymap's held-key suppression). It must not consume
    /// the physical-echo guard.
    pub fn on_ime_commit(&mut self, text: &str) {
        self.on_text_inner(text, true);
    }

    fn on_text_inner(&mut self, text: &str, from_ime: bool) {
        self.egui_events.push(egui::Event::Text(text.to_string()));
        if !from_ime && self.suppress_next_text_echo {
            // Echo of the physical press already sent by on_key: swallow
            // for the server (one-shot, whole text event).
            self.suppress_next_text_echo = false;
            return;
        }
        let connected = matches!(self.conn, ConnState::Connected { .. });
        let widget_focused = self.ctx.memory(|m| m.focused().is_some());
        if !connected || widget_focused || self.keymap.is_none() {
            return;
        }
        let Some(keymap) = self.keymap.as_mut() else {
            return;
        };
        for (keysym, down) in keymap.handle_text(text) {
            self.net.send(NetCommand::SendKeysym { keysym, down });
        }
    }

    /// Wheel scroll (points) from winit; consumed by the framebuffer view.
    pub fn on_wheel(&mut self, dx: f32, dy: f32) {
        self.wheel_delta += vec2(dx, dy);
        self.redraw_requested = true;
    }

    /// Focus gained: sync the clipboard immediately instead of waiting
    /// for the next poll tick — the copy usually happened in another
    /// app while this window was unfocused (and an occluded Wayland
    /// window may not redraw, hence not poll, at all while hidden).
    pub fn on_focus_gained(&mut self) {
        self.last_clip_poll = None;
        self.poll_system_clipboard();
    }

    /// Focus lost (window / viewport): release everything (PLAN §B.3).
    pub fn on_focus_lost(&mut self) {
        self.release_all_inputs();
        self.egui_events.clear();
    }

    fn release_all_inputs(&mut self) {
        if let Some(keymap) = self.keymap.as_mut() {
            let _ = keymap.release_all();
        }
        self.net.send(NetCommand::ReleaseAllInputs);
        self.suppress_next_text_echo = false;
        self.pointer_mask = 0;
        self.last_sent_pos = None;
        self.wheel.clear();
    }

    /// Always-on local→server clipboard sync: poll the system clipboard
    /// (throttled) and forward new text to the server. Loop prevention lives
    /// in `ClipboardSync::on_local` (text this server is already known to
    /// have — sent by us or received from it — is not echoed back).
    /// Every connected window (separate process) polls independently, so
    /// the latest OS clipboard reaches every destination. Called once per
    /// frame; the actual clipboard read happens at most every
    /// `CLIPBOARD_POLL_INTERVAL`.
    pub fn poll_system_clipboard(&mut self) {
        if !matches!(self.conn, ConnState::Connected { .. }) {
            self.last_clip_poll = None;
            return;
        }
        let now = Instant::now();
        if self
            .last_clip_poll
            .is_some_and(|t| now.duration_since(t) < CLIPBOARD_POLL_INTERVAL)
        {
            return;
        }
        self.last_clip_poll = Some(now);
        self.push_local_clipboard();
    }

    /// Push the system clipboard to the server (「📋→サーバー」 button, Ctrl+C/V).
    pub fn push_local_clipboard(&mut self) {
        let Some(text) = self.sys_clip.get_text() else {
            return;
        };
        if let Some(text) = self.clipboard.on_local(&text) {
            self.net.send(NetCommand::SendClipboard(text));
        }
    }

    // -----------------------------------------------------------------------
    // Per-frame work
    // -----------------------------------------------------------------------

    /// Drain network events, run one egui pass and paint it.
    /// Returns `true` if the window should close.
    pub fn frame(
        &mut self,
        painter: &mut egui_glow::Painter,
        screen_size_px: [u32; 2],
        screen_size_points: Vec2,
        pixels_per_point: f32,
    ) -> bool {
        self.scale_factor = pixels_per_point;
        self.drain_net_events();
        self.upload_latest_frame();

        let mut input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(
                pos2(0.0, 0.0),
                screen_size_points.max(vec2(64.0, 64.0)),
            )),
            time: Some(
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_secs_f64())
                    .unwrap_or(0.0),
            ),
            max_texture_side: Some(16384),
            focused: true,
            events: std::mem::take(&mut self.egui_events),
            ..Default::default()
        };
        // pixels_per_point: egui 0.38 computes it as
        // `zoom_factor * viewport().native_pixels_per_point.unwrap_or(1.0)`,
        // so the native DPI must be provided on the ROOT viewport each frame.
        // Without this egui assumes 1.0 while we lay out in points and paint
        // into the full physical viewport → UI confined to the top-left
        // 1/scale corner. Set every frame so runtime DPI changes (monitor
        // move, `ScaleFactorChanged`) are picked up immediately.
        input.viewports.insert(
            egui::ViewportId::ROOT,
            egui::ViewportInfo {
                native_pixels_per_point: Some(pixels_per_point),
                focused: Some(true),
                ..Default::default()
            },
        );

        let full = {
            // Context is an Arc-like handle; clone so the UI closure can take
            // &mut self while run_ui keeps its &Context.
            let ctx = self.ctx.clone();
            ctx.run_ui(input, |ui| {
                self.root_ui(ui);
            })
        };

        // Local copies from egui widgets (TextEdit Ctrl+C etc.).
        for cmd in &full.platform_output.commands {
            if let egui::OutputCommand::CopyText(text) = cmd {
                self.sys_clip.set_text(text);
                if let Some(text) = self.clipboard.on_local(text) {
                    self.net.send(NetCommand::SendClipboard(text));
                }
            }
        }

        let shapes = full.shapes;
        let ppp = full.pixels_per_point;
        let mut textures_delta = full.textures_delta;
        let clipped = self.ctx.tessellate(shapes, ppp);
        painter.paint_and_update_textures(screen_size_px, ppp, &clipped, &mut textures_delta);

        self.vnc_pointer_poll();
        self.poll_system_clipboard();
        if let Some(k) = self.keymap.as_mut() {
            k.end_frame();
        }
        self.wheel_delta = Vec2::ZERO;

        self.quit_requested
    }

    fn drain_net_events(&mut self) {
        while let Ok(event) = self.net.event_rx.try_recv() {
            match event {
                NetEvent::Connected {
                    width,
                    height,
                    name,
                } => {
                    self.conn = ConnState::Connected {
                        width,
                        height,
                        name,
                    };
                    self.last_error = None;
                    // (Re)connected — including automatic reconnects that
                    // never pass through `connect_selected`/`clear()`:
                    // forget what the server was known to have so the
                    // next poll re-sends the current OS clipboard. A
                    // send that was lost while the old connection was
                    // dying (known had already advanced) otherwise never
                    // reached the new session. Duplicate ClientCutText
                    // when the server already holds the text is harmless.
                    self.clipboard.clear();
                }
                NetEvent::DesktopResized { width, height } => {
                    // Remote resize: update the connected view immediately.
                    if let ConnState::Connected { name, .. } = &self.conn {
                        self.conn = ConnState::Connected {
                            width,
                            height,
                            name: name.clone(),
                        };
                    }
                }
                NetEvent::Bell => {
                    // Just log it. Turning bells into warning banners was
                    // wrong: remote apps beep frequently (e.g. every failed
                    // unlock attempt), and each banner permanently shrank
                    // the framebuffer area until dismissed.
                    log::debug!("server bell");
                }
                NetEvent::ClipboardText(text) => {
                    if let Some(text) = self.clipboard.on_server(&text) {
                        self.sys_clip.set_text(&text);
                    }
                }
                NetEvent::Disconnected { reason } => {
                    self.release_all_inputs();
                    self.keymap = None;
                    self.last_error = Some(reason.clone());
                    // Always land on the disconnected state here. A pending
                    // auto-reconnect arrives as a ReconnectWait event right
                    // after (same drain pass, so no flicker); when no such
                    // event follows — e.g. the net layer gave up after
                    // repeated auth failures (R4) or the user disconnected —
                    // the countdown must not linger on screen.
                    self.conn = ConnState::Disconnected;
                }
                NetEvent::ReconnectWait { attempt, delay_ms } => {
                    self.conn = ConnState::ReconnectWait {
                        attempt,
                        retry_at: Instant::now() + Duration::from_millis(delay_ms),
                        delay_ms,
                    };
                }
            }
        }
    }

    /// All tiles created and uploaded (ready to paint).
    fn tiles_ready(&self) -> bool {
        !self.tiles.is_empty() && self.tiles.iter().all(|t| t.tex.is_some())
    }

    fn upload_latest_frame(&mut self) {
        // Consume bounded frame notifications (cap 2; dropped by the net
        // thread when we lag). Upload whenever one arrives or tiles are
        // missing. The ping-pong always holds the latest frame and its
        // dirty set, so a dropped notification can never strand pixels:
        // the next upload drains the accumulated dirty rects.
        while self.net.frame_rx.try_recv().is_ok() {
            self.fb_dirty = true;
        }
        if !self.fb_dirty && self.tiles_ready() {
            return;
        }
        // Blocking lock (not try_lock): the net thread only holds the
        // ping-pong lock for brief rectangle copies now, so waiting is
        // bounded to a few ms at worst — and an upload can never be
        // starved the way `try_lock` was when the net thread held the
        // lock across its poll (measured: 2,940 consecutive try_lock
        // failures, no upload for 50 s — the ">20 s lag" bug).
        //
        // Only dirty tiles are gathered (stride copy out of the latest
        // slot) — no full-frame clone. A 28×28 clock tick now costs one
        // 256×256 tile instead of copying + uploading 8.3 MB.
        let gathered: Vec<(usize, Vec<u8>, u32, u32)> = {
            let mut guard = self.net.fb.lock().unwrap();
            // Validate dimensions first (copy scalars out, ending the
            // slot borrow) so a resize-in-flight does not drain dirty.
            let meta = match guard.read_latest() {
                Some((meta, bytes))
                    if meta.width > 0
                        && meta.height > 0
                        && bytes.len() == (meta.width as usize) * (meta.height as usize) * 4 =>
                {
                    meta
                }
                _ => return, // no frame yet or inconsistent; retry next frame
            };
            if (meta.width, meta.height) != self.tile_dims {
                self.tile_dims = (meta.width, meta.height);
                self.tiles = view::tile_rects(meta.width, meta.height)
                    .into_iter()
                    .map(|rect| FbTile { rect, tex: None })
                    .collect();
            }
            let (full, dirty) = guard.take_dirty();
            let bytes = guard.read_latest().expect("validated above").1;
            let mut out = Vec::new();
            for (i, tile) in self.tiles.iter().enumerate() {
                let (x, y, tw, th) = tile.rect;
                if tile.tex.is_none() || full || view::rects_intersect(x, y, tw, th, &dirty) {
                    out.push((i, view::gather_tile(bytes, meta.width, tile.rect), tw, th));
                }
            }
            out
        };
        self.fb_dirty = false;
        for (i, pixels, tw, th) in gathered {
            let image =
                egui::ColorImage::from_rgba_unmultiplied([tw as usize, th as usize], &pixels);
            match &mut self.tiles[i].tex {
                Some(tex) => tex.set(image, TextureOptions::NEAREST),
                None => {
                    self.tiles[i].tex = Some(self.ctx.load_texture(
                        format!("glintvnc-tile-{i}"),
                        image,
                        TextureOptions::NEAREST,
                    ));
                }
            }
        }
        self.redraw_requested = true;
    }

    // -----------------------------------------------------------------------
    // UI
    // -----------------------------------------------------------------------

    fn root_ui(&mut self, ui: &mut Ui) {
        egui::Panel::top("toolbar")
            .frame(
                egui::Frame::new()
                    .fill(PANEL_BG)
                    .inner_margin(egui::Margin::symmetric(8, 6))
                    .stroke(egui::Stroke::new(1.0, Color32::from_rgb(52, 60, 72))),
            )
            .show(ui, |ui| self.toolbar(ui));
        egui::CentralPanel::default().show(ui, |ui| self.central(ui));

        if let Some(editor) = self.editor.take() {
            self.editor_window(ui.ctx(), editor);
        }
    }

    fn toolbar(&mut self, ui: &mut Ui) {
        ui.add_space(2.0);
        ui.horizontal(|ui| {
            // Profile selection
            let names: Vec<String> = self.cfg.profiles.iter().map(|p| p.name.clone()).collect();
            let selected_name = self
                .cfg
                .selected_profile()
                .map(|p| p.name.clone())
                .unwrap_or_else(|| "—".to_string());
            ComboBox::from_id_salt("profile")
                .width(160.0)
                .selected_text(selected_name)
                .show_ui(ui, |ui| {
                    for name in &names {
                        ui.selectable_value(&mut self.cfg.selected, Some(name.clone()), name);
                    }
                });
            if ui
                .add_enabled(!self.child_window, egui::Button::new("＋ 新規"))
                .on_hover_text("新しいプロファイル")
                .clicked()
            {
                self.create_and_open_new_profile();
            }
            if ui
                .add_enabled(!self.child_window, egui::Button::new("編集"))
                .on_hover_text("プロファイルを編集")
                .clicked()
            {
                self.open_editor(false);
            }
            let can_delete = !self.child_window
                && self.active_profile.is_none()
                && self.cfg.selected_profile().is_some();
            if ui
                .add_enabled(can_delete, egui::Button::new("削除"))
                .on_hover_text("プロファイルを削除")
                .clicked()
            {
                self.delete_selected();
            }

            ui.separator();

            // Connect / disconnect / reconnect
            match &self.conn {
                ConnState::Disconnected | ConnState::ReconnectWait { .. } => {
                    let connect_btn = egui::Button::new(
                        RichText::new("接続").strong().color(Color32::WHITE),
                    )
                    .fill(ACCENT);
                    if ui.add(connect_btn).on_hover_text("選択中のプロファイルに接続").clicked() {
                        self.connect_selected();
                    }
                }
                ConnState::Connecting => {
                    ui.add(egui::Spinner::new().size(16.0));
                    ui.label("接続中…");
                }
                ConnState::Connected { .. } => {
                    if ui.button("切断").clicked() {
                        self.net.send(NetCommand::Disconnect);
                        self.conn = ConnState::Disconnected;
                        self.keymap = None;
                    }
                }
            }
            if matches!(
                self.conn,
                ConnState::Disconnected | ConnState::ReconnectWait { .. }
            ) && self.active_profile.is_some()
                && ui.button("再接続").on_hover_text("今すぐ再接続").clicked()
            {
                self.net.send(NetCommand::ReconnectNow);
                self.conn = ConnState::Connecting;
            }
            if matches!(self.conn, ConnState::Connected { .. })
                && ui
                    .button("再描画")
                    .on_hover_text("非インクリメンタル更新要求 (Ctrl+R)")
                    .clicked()
            {
                self.net.send(NetCommand::RequestFullRefresh);
            }
            if ui
                .button("＋新規ウィンドウ")
                .on_hover_text("選択中のプロファイルで新しいウィンドウを開き、同時に接続します (複数台同時操作用)")
                .clicked()
            {
                self.spawn_new_window();
            }
            if self.child_window {
                ui.label(RichText::new("(子ウィンドウ: 設定は保存されません)").weak().small());
            }
            ui.with_layout(Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(
                    RichText::new(self.status_text())
                        .strong()
                        .color(self.status_color()),
                );
            });
        });
        ui.add_space(2.0);
    }

    fn status_text(&self) -> String {
        match &self.conn {
            ConnState::Disconnected => match &self.last_error {
                Some(reason) => format!("切断: {reason}"),
                None => "未接続".into(),
            },
            ConnState::Connecting => "接続中…".into(),
            ConnState::Connected {
                width,
                height,
                name,
            } => {
                format!("接続中: {name} ({width}×{height})")
            }
            ConnState::ReconnectWait {
                attempt,
                retry_at,
                delay_ms,
            } => {
                let remain = fmt_secs_fractional(
                    retry_at
                        .saturating_duration_since(Instant::now())
                        .as_millis() as u64,
                );
                format!(
                    "再接続待ち: {attempt}回目 / {}秒後 (残り{remain}秒)",
                    fmt_secs_fractional(*delay_ms)
                )
            }
        }
    }

    /// Status text color (always paired with the text itself, never color-only).
    fn status_color(&self) -> Color32 {
        match &self.conn {
            ConnState::Connected { .. } => OK_GREEN,
            ConnState::Connecting => Color32::from_rgb(120, 180, 240),
            ConnState::ReconnectWait { .. } => crate::ui_theme::WARN_AMBER,
            ConnState::Disconnected => {
                if self.last_error.is_some() {
                    ERROR_RED
                } else {
                    Color32::from_rgb(168, 178, 190)
                }
            }
        }
    }

    /// Create a fresh profile (unique name), select it and open the editor.
    fn create_and_open_new_profile(&mut self) {
        let mut name = "新しいプロファイル".to_string();
        let mut n = 2;
        while self.cfg.profiles.iter().any(|p| p.name == name) {
            name = format!("新しいプロファイル{n}");
            n += 1;
        }
        self.cfg.profiles.push(Profile::new(name.clone()));
        self.cfg.selected = Some(name);
        self.open_editor(true);
        self.save_config_quiet();
    }

    fn central(&mut self, ui: &mut Ui) {
        // Warning banners (secrets store, keymap, optimisation warnings).
        // Each is framed and dismissible so it never becomes an undeletable
        // strip that permanently shrinks the framebuffer area.
        if let Some(w) = self.secrets_warning.clone() {
            if warning_banner(ui, "警告", &w) {
                self.secrets_warning = None;
            }
        }
        let km_warnings = self.keymap_warnings.clone();
        let mut remove_km: Option<usize> = None;
        for (i, w) in km_warnings.iter().enumerate() {
            if warning_banner(ui, "キーボード設定", w) {
                remove_km = Some(i);
            }
        }
        if let Some(i) = remove_km {
            if i < self.keymap_warnings.len() {
                self.keymap_warnings.remove(i);
            }
        }
        let queued: Vec<String> = self.warnings.iter().cloned().collect();
        let mut remove_at: Option<usize> = None;
        for (i, w) in queued.iter().enumerate() {
            if warning_banner(ui, "", w) {
                remove_at = Some(i);
            }
        }
        if let Some(i) = remove_at {
            if i < self.warnings.len() {
                self.warnings.remove(i);
            }
        }

        // Scale selector when connected.
        if matches!(self.conn, ConnState::Connected { .. }) {
            ui.horizontal(|ui| {
                ui.label("表示:");
                let mut sel = self.scale;
                for (label, s) in [
                    ("Fit", DisplayScale::Fit),
                    ("1:1", DisplayScale::OneToOne),
                    ("Stretch", DisplayScale::Stretch),
                ] {
                    if ui.selectable_label(sel == s, label).clicked() {
                        sel = s;
                    }
                }
                if sel != self.scale {
                    self.scale = sel;
                    self.save_config_quiet();
                }
                ui.with_layout(Layout::right_to_left(egui::Align::Center), |ui| {
                    if self.clipboard.enabled
                        && ui
                            .button("→サーバーへ送る")
                            .on_hover_text("ローカルのクリップボードをサーバーへ送る")
                            .clicked()
                    {
                        self.push_local_clipboard();
                    }
                });
            });
        }

        // Framebuffer / placeholder
        match &self.conn {
            ConnState::Connected { width, height, .. } => {
                let (w, h) = (*width, *height);
                self.framebuffer_view(ui, w, h);
            }
            ConnState::Connecting => {
                let avail = ui.available_rect_before_wrap();
                ui.allocate_rect(avail, Sense::hover());
                let center = avail.center();
                let color = ui.visuals().strong_text_color();
                let mut child = ui.new_child(UiBuilder::new().max_rect(Rect::from_center_size(
                    center + vec2(0.0, -20.0),
                    vec2(32.0, 32.0),
                )));
                child.add(egui::Spinner::new().size(32.0));
                ui.painter().text(
                    center + vec2(0.0, 20.0),
                    egui::Align2::CENTER_CENTER,
                    "接続中…",
                    egui::FontId::proportional(14.0),
                    color,
                );
            }
            ConnState::ReconnectWait {
                attempt,
                retry_at,
                delay_ms,
            } => {
                let remain = fmt_secs_fractional(
                    retry_at
                        .saturating_duration_since(Instant::now())
                        .as_millis() as u64,
                );
                let strong = ui.visuals().strong_text_color();
                let weak = ui.visuals().weak_text_color();
                let mut lines = vec![
                    (
                        format!("接続が切断されました — 自動再接続 {attempt}回目"),
                        egui::FontId::proportional(20.0),
                        strong,
                    ),
                    (
                        format!(
                            "{}秒待機中 (残り{remain}秒)",
                            fmt_secs_fractional(*delay_ms)
                        ),
                        egui::FontId::proportional(20.0),
                        strong,
                    ),
                ];
                if let Some(reason) = &self.last_error {
                    lines.push((reason.clone(), egui::FontId::proportional(12.0), weak));
                }
                lines.push((
                    "待たずに再接続するには「↻ 再接続」".to_string(),
                    egui::FontId::proportional(14.0),
                    strong,
                ));
                centered_lines(ui, &lines);
                ui.ctx().request_repaint_after(Duration::from_millis(250));
            }
            ConnState::Disconnected => {
                self.disconnected_view(ui);
            }
        }
    }

    /// Disconnected landing screen: profile cards with connect/edit actions.
    /// Card click selects the profile; the primary button connects at once.
    fn disconnected_view(&mut self, ui: &mut Ui) {
        let summaries: Vec<(String, String, u16, String, DisplayScale, bool)> = self
            .cfg
            .profiles
            .iter()
            .map(|p| {
                (
                    p.name.clone(),
                    p.host.clone(),
                    p.port,
                    p.keyboard_preset.clone(),
                    p.scale,
                    p.auto_reconnect,
                )
            })
            .collect();
        let selected = self.cfg.selected.clone();
        let last_error = self.last_error.clone();
        let child = self.child_window;
        let mut connect_name: Option<String> = None;
        let mut edit_name: Option<String> = None;
        let mut delete_name: Option<String> = None;
        let mut pick_name: Option<String> = None;

        ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            ui.vertical_centered(|ui| {
                ui.set_max_width(680.0);
                ui.add_space(28.0);
                ui.label(RichText::new("GlintVNC").size(30.0).strong());
                ui.add_space(2.0);
                ui.label(
                    RichText::new("プロファイルを選んで接続します。クリップボードは接続中に常に共有されます。")
                        .weak(),
                );
                if let Some(reason) = &last_error {
                    ui.add_space(10.0);
                    egui::Frame::new()
                        .fill(Color32::from_rgb(58, 26, 26))
                        .corner_radius(crate::ui_theme::rounding(8))
                        .inner_margin(egui::Margin::symmetric(12, 8))
                        .show(ui, |ui| {
                            ui.label(
                                RichText::new(format!("切断されました: {reason}"))
                                    .color(Color32::from_rgb(244, 170, 170)),
                            );
                        });
                }
                ui.add_space(18.0);
                if summaries.is_empty() {
                    ui.label("プロファイルがまだありません。");
                    ui.add_space(8.0);
                    if ui
                        .add_enabled(!child, egui::Button::new(RichText::new("新しいプロファイルを作成").strong()).fill(ACCENT))
                        .clicked()
                    {
                        pick_name = Some("\u{0}new".to_string());
                    }
                }
                for (name, host, port, preset, scale, auto_reconnect) in &summaries {
                    let is_selected = selected.as_deref() == Some(name.as_str());
                    let stroke = if is_selected {
                        egui::Stroke::new(1.5, ACCENT)
                    } else {
                        egui::Stroke::new(1.0, Color32::from_rgb(52, 60, 72))
                    };
                    let resp = egui::Frame::new()
                        .fill(CARD_BG)
                        .corner_radius(crate::ui_theme::rounding(10))
                        .inner_margin(egui::Margin::symmetric(14, 12))
                        .stroke(stroke)
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.vertical(|ui| {
                                    ui.label(RichText::new(name.clone()).size(16.0).strong());
                                    ui.label(
                                        RichText::new(format!("{host}:{port}"))
                                            .color(Color32::from_rgb(200, 208, 218)),
                                    );
                                    ui.label(
                                        RichText::new(format!(
                                            "キーボード: {preset} / 表示: {} / 自動再接続: {}",
                                            match scale {
                                                DisplayScale::Fit => "Fit",
                                                DisplayScale::OneToOne => "1:1",
                                                DisplayScale::Stretch => "Stretch",
                                            },
                                            if *auto_reconnect { "on" } else { "off" }
                                        ))
                                        .weak()
                                        .small(),
                                    );
                                });
                                ui.with_layout(Layout::right_to_left(egui::Align::Center), |ui| {
                                    let connect_btn = egui::Button::new(
                                        RichText::new("接続").strong().color(Color32::WHITE),
                                    )
                                    .fill(ACCENT);
                                    if ui.add(connect_btn).clicked() {
                                        connect_name = Some(name.clone());
                                    }
                                    if ui
                                        .add_enabled(!child, egui::Button::new("編集"))
                                        .clicked()
                                    {
                                        edit_name = Some(name.clone());
                                    }
                                    if ui
                                        .add_enabled(!child, egui::Button::new("削除"))
                                        .on_hover_text("このプロファイルを削除")
                                        .clicked()
                                    {
                                        delete_name = Some(name.clone());
                                    }
                                });
                            });
                        });
                    if resp.response.clicked() && connect_name.is_none() && edit_name.is_none() {
                        pick_name = Some(name.clone());
                    }
                    ui.add_space(8.0);
                }
                if !summaries.is_empty() {
                    ui.add_space(2.0);
                    if ui
                        .add_enabled(!child, egui::Button::new("＋ 新しいプロファイルを作成"))
                        .on_hover_text("新しいプロファイルを作成して編集画面を開く")
                        .clicked()
                    {
                        pick_name = Some("\u{0}new".to_string());
                    }
                }
                ui.add_space(24.0);
            });
        });

        if let Some(n) = connect_name {
            self.cfg.selected = Some(n);
            self.connect_selected();
        } else if let Some(n) = edit_name {
            self.cfg.selected = Some(n);
            self.open_editor(false);
        } else if let Some(n) = delete_name {
            self.cfg.selected = Some(n);
            self.delete_selected();
        } else if let Some(n) = pick_name {
            if n == "\u{0}new" {
                self.create_and_open_new_profile();
            } else {
                self.cfg.selected = Some(n);
                self.save_config_quiet();
            }
        }
    }

    /// The VNC framebuffer: tiled texture paint + pointer/wheel handling.
    fn framebuffer_view(&mut self, ui: &mut Ui, fb_w: u32, fb_h: u32) {
        if !self.tiles_ready() {
            let avail = ui.available_rect_before_wrap();
            ui.scope_builder(
                UiBuilder::new().max_rect(avail).layout(
                    Layout::top_down(egui::Align::Center).with_main_align(egui::Align::Center),
                ),
                |ui| {
                    ui.add(egui::Spinner::new().size(28.0));
                    ui.label("最初のフレームを待機中…");
                },
            );
            ui.ctx().request_repaint();
            return;
        }
        // Snapshot of (texture id, fb rect) per tile so the paint
        // closures below don't borrow `self` while the view is built.
        let tile_paints: Vec<(egui::TextureId, (u32, u32, u32, u32))> = self
            .tiles
            .iter()
            .filter_map(|t| t.tex.as_ref().map(|tex| (tex.id(), t.rect)))
            .collect();
        let tile_dims = self.tile_dims;
        let paint_tiles = |ui: &mut Ui, dest: Rect| {
            for (id, rect) in &tile_paints {
                let sub = view::tile_dest_rect(dest, tile_dims, *rect);
                ui.painter().image(
                    *id,
                    sub,
                    Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                    Color32::WHITE,
                );
            }
        };

        let avail = ui.available_rect_before_wrap();
        let tex_size = Vec2::new(fb_w as f32, fb_h as f32);

        // One-shot scroll container for 1:1; fixed placement for Fit/Stretch.
        let (dest, response) = match self.scale {
            DisplayScale::OneToOne => {
                let mut out = None;
                ScrollArea::both()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        let content =
                            Rect::from_min_size(ui.cursor().min, Vec2::new(tex_size.x, tex_size.y));
                        let resp = ui.allocate_rect(content, Sense::click_and_drag());
                        paint_tiles(ui, content);
                        ui.painter().rect_stroke(
                            content,
                            crate::ui_theme::rounding(2),
                            egui::Stroke::new(1.0, Color32::from_rgb(90, 100, 115)),
                            egui::StrokeKind::Inside,
                        );
                        out = Some((content, resp));
                    });
                out.unwrap()
            }
            _ => {
                let t = ViewTransform::compute(avail, tex_size.x, tex_size.y, self.scale);
                // Fit letterboxes around avail.center() and Stretch returns
                // avail itself, so t.dest ⊆ avail ⊆ the ui clip rect: the
                // absolute-rect allocation below cannot misplace or clip the
                // image, and it tracks the window size on every resize.
                let resp = ui.allocate_rect(t.dest, Sense::click_and_drag());
                paint_tiles(ui, t.dest);
                ui.painter().rect_stroke(
                    t.dest,
                    crate::ui_theme::rounding(2),
                    egui::Stroke::new(1.0, Color32::from_rgb(90, 100, 115)),
                    egui::StrokeKind::Inside,
                );
                (t.dest, resp)
            }
        };
        let _ = response;

        let t = ViewTransform {
            dest,
            fb_size: vec2(fb_w as f32, fb_h as f32),
            scale: self.scale,
        };
        self.view = Some(t);

        // Pointer buttons held (from egui input, which we feed from winit).
        let hover_pos = ui.ctx().input(|i| i.pointer.latest_pos());
        if t.contains(hover_pos.unwrap_or_default()) {
            let mut mask = 0u8;
            for btn in [
                PointerButton::Primary,
                PointerButton::Secondary,
                PointerButton::Middle,
                PointerButton::Extra1,
                PointerButton::Extra2,
            ] {
                if ui.ctx().input(|i| i.pointer.button_down(btn)) {
                    mask |= pointer_bit(btn);
                }
            }
            self.pointer_mask = mask;
            // Wheel (accumulated from winit this frame) → VNC buttons 4-7.
            let d = std::mem::take(&mut self.wheel_delta);
            self.wheel.feed(d.x, d.y);
        } else {
            // Pointer left the view: release held buttons.
            self.pointer_mask = 0;
            self.wheel_delta = Vec2::ZERO;
        }

        // Hide egui's cursor over the framebuffer so the remote cursor takes over.
        if t.contains(hover_pos.unwrap_or_default()) {
            ui.ctx()
                .output_mut(|o| o.cursor_icon = egui::CursorIcon::None);
        }
    }

    /// Send at most one pointer update per frame (latest coordinates only).
    fn vnc_pointer_poll(&mut self) {
        // Wheel events first (press+release pairs around current mask).
        let buttons: Vec<u8> = std::mem::take(&mut self.wheel.pending);
        if let Some(view) = &self.view {
            for b in buttons {
                let bit = WheelState::button_bit(b);
                let (x, y) = self.vnc_cursor_or_center(view);
                self.net.send(NetCommand::SendPointer {
                    x,
                    y,
                    buttons: self.pointer_mask | bit,
                });
                self.net.send(NetCommand::SendPointer {
                    x,
                    y,
                    buttons: self.pointer_mask,
                });
            }
        }

        let Some(view) = self.view else { return };
        let Some((x, y)) = self.vnc_cursor(&view) else {
            // Pointer outside: release any held buttons once.
            if self.pointer_mask == 0 && self.last_sent_pos.map(|(_, _, m)| m) != Some(0) {
                let (cx, cy) = self.vnc_cursor_or_center(&view);
                self.net.send(NetCommand::SendPointer {
                    x: cx,
                    y: cy,
                    buttons: 0,
                });
                self.last_sent_pos = Some((cx, cy, 0));
            }
            return;
        };
        let mask = self.pointer_mask;
        if self.last_sent_pos != Some((x, y, mask)) {
            self.net.send(NetCommand::SendPointer {
                x,
                y,
                buttons: mask,
            });
            self.last_sent_pos = Some((x, y, mask));
        }
    }

    fn vnc_cursor(&self, view: &ViewTransform) -> Option<(u16, u16)> {
        let pos = self.ctx.input(|i| i.pointer.latest_pos())?;
        view.screen_to_fb(pos)
    }

    fn vnc_cursor_or_center(&self, view: &ViewTransform) -> (u16, u16) {
        self.vnc_cursor(view)
            .unwrap_or(((view.fb_size.x as u16) / 2, (view.fb_size.y as u16) / 2))
    }

    // -----------------------------------------------------------------------
    // Profiles
    // -----------------------------------------------------------------------

    fn open_editor(&mut self, is_new: bool) {
        let Some(sel) = self.cfg.selected.clone() else {
            return;
        };
        let Some(idx) = self.cfg.profiles.iter().position(|p| p.name == sel) else {
            return;
        };
        let draft = self.cfg.profiles[idx].clone();
        // Do not fetch the stored password into the editor: the field is
        // write-only ("空欄なら変更しない") and a Secret Service read can
        // block on an unlock prompt, which would freeze the UI thread.
        let password = String::new();
        self.editor = Some(Editor {
            open: true,
            is_new,
            index: Some(idx),
            draft,
            password,
            error: None,
            selected_physical: None,
            shift_mode: false,
        });
    }

    fn editor_window(&mut self, ctx: &Context, mut ed: Editor) {
        let title = if ed.is_new {
            "プロファイル編集 (新規)"
        } else {
            "プロファイル編集"
        };
        let mut open = ed.open;
        let _shown = egui::Window::new(title)
            .open(&mut open)
            .resizable(true)
            .collapsible(false)
            // Center on the screen_rect (in points) instead of the default
            // top-left-ish first-free position, and keep a usable minimum
            // width (logical points).
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .default_width(720.0)
            .min_width(600.0)
            .show(ctx, |ui| {
                ui.spacing_mut().item_spacing = egui::vec2(8.0, 10.0);
                egui::ScrollArea::vertical()
                    .max_height(620.0)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        editor_section(ui, "接続先・表示・キーボード", |ui| {
                egui::Grid::new("profile_fields")
                    .num_columns(2)
                    .spacing([14.0, 10.0])
                    .show(ui, |ui| {
                        ui.label("名前");
                        ui.text_edit_singleline(&mut ed.draft.name);
                        ui.end_row();
                        ui.label("ホスト");
                        ui.text_edit_singleline(&mut ed.draft.host);
                        ui.end_row();
                        ui.label("ポート");
                        let mut port_s = ed.draft.port.to_string();
                        if ui.text_edit_singleline(&mut port_s).changed() {
                            if let Ok(p) = port_s.trim().parse::<u16>() {
                                ed.draft.port = p;
                            }
                        }
                        ui.end_row();
                        ui.label("パスワード");
                        ui.vertical(|ui| {
                            ui.add(
                                egui::TextEdit::singleline(&mut ed.password)
                                    .password(true)
                                    .hint_text("空欄なら変更しない"),
                            );
                            ui.label(
                                RichText::new("OS の秘密情報ストア (Secret Service) にのみ保存されます")
                                    .weak()
                                    .small(),
                            );
                        });
                        ui.end_row();
                        ui.label("表示スケール");
                        ui.horizontal(|ui| {
                            for s in
                                [DisplayScale::Fit, DisplayScale::OneToOne, DisplayScale::Stretch]
                            {
                                let label = match s {
                                    DisplayScale::Fit => "Fit (全体表示)",
                                    DisplayScale::OneToOne => "1:1 (等倍)",
                                    DisplayScale::Stretch => "Stretch (伸縮)",
                                };
                                if ui.selectable_label(ed.draft.scale == s, label).clicked() {
                                    ed.draft.scale = s;
                                }
                            }
                        });
                        ui.end_row();
                        ui.label("ホイール倍率");
                        ui.vertical(|ui| {
                            ui.horizontal(|ui| {
                                for m in [1u32, 2, 3, 5, 10, 20, 50] {
                                    if ui
                                        .selectable_label(
                                            ed.draft.wheel_multiplier == m,
                                            format!("×{m}"),
                                        )
                                        .on_hover_text(format!(
                                            "1ノッチでホイールイベントを{m}回送信します"
                                        ))
                                        .clicked()
                                    {
                                        ed.draft.wheel_multiplier = m;
                                    }
                                }
                            });
                            // Arbitrary value between the presets (1..=50):
                            // ×20/×50 cover trackpad-like remote scrolling
                            // where even ×10 still feels too slow.
                            ui.horizontal(|ui| {
                                ui.label("任意:");
                                ui.add(
                                    egui::DragValue::new(&mut ed.draft.wheel_multiplier)
                                        .range(1..=50)
                                        .prefix("×"),
                                );
                            });
                            ui.label(
                                RichText::new(
                                    "スクロールが小さく感じる場合は増やしてください (macOS では ×3〜×5 が目安、物足りなければ ×20〜×50 も可)",
                                )
                                .weak()
                                .small(),
                            );
                        });
                        ui.end_row();
                        ui.label("キーボード");
                        // One-tap preset buttons (no typing of preset names).
                        let current_preset = crate::keymap::Preset::from_name(&ed.draft.keyboard_preset)
                            .unwrap_or_default();
                        ui.vertical(|ui| {
                            ui.horizontal_wrapped(|ui| {
                                for p in crate::keymap::Preset::ALL {
                                    if ui
                                        .selectable_label(current_preset == p, p.label())
                                        .on_hover_text(p.description())
                                        .clicked()
                                    {
                                        ed.draft.keyboard_preset = p.name().to_string();
                                    }
                                }
                            });
                            ui.label(RichText::new(current_preset.description()).weak().small());
                        });
                        ui.end_row();
                        if current_preset.is_apple() {
                            ui.label("Commandキー (⌘)");
                            ui.horizontal(|ui| {
                                if ui
                                    .selectable_label(ed.draft.command_as == "super", "⌘ → Super (Win)")
                                    .on_hover_text("⌘キーを Super_L/R として送ります")
                                    .clicked()
                                {
                                    ed.draft.command_as = "super".into();
                                }
                                if ui
                                    .selectable_label(ed.draft.command_as == "ctrl", "⌘ → Ctrl")
                                    .on_hover_text("⌘キーを Control_L/R として送ります (コピー/貼付に便利)")
                                    .clicked()
                                {
                                    ed.draft.command_as = "ctrl".into();
                                }
                            });
                            ui.end_row();
                        }
                    });
                        });
                ui.add_space(2.0);
                editor_section(ui, "動作", |ui| {
                    ui.checkbox(&mut ed.draft.auto_reconnect, "自動再接続 (切断時に再接続を試みる)");
                    ui.label(
                        RichText::new("クリップボードは常に双方向で共有されます (設定不要)")
                            .weak(),
                    );
                    ui.checkbox(
                        &mut ed.draft.send_text_as_unicode,
                        "テキスト入力をUnicode keysymとして送る (IME非対応・推奨on)",
                    );
                });

                // One-tap templates for the classic remaps.
                ui.collapsing("よく使う割当 (ワンタッチ)", |ui| {
                    ui.horizontal_wrapped(|ui| {
                        for (i, (label, _)) in crate::keymap::remap_templates().iter().enumerate() {
                            if ui.button(*label).clicked() {
                                crate::keymap::apply_template(&mut ed.draft.remaps, i);
                            }
                        }
                    });
                    if ui.button("リマップをすべてクリア").clicked() {
                        ed.draft.remaps.clear();
                        ed.selected_physical = None;
                    }
                    ui.label(RichText::new("ボタンひとつで、現在の一覧に上書き追加されます (同じキーは置き換え)。").weak().small());
                });

                // Button-only visual assignment: pick a physical key on the
                // pictured keyboard, then pick what to send. No keysym names
                // need to be typed.
                ui.collapsing("キーボードから選んで割当 (ボタンだけ)", |ui| {
                    match &ed.selected_physical {
                        Some(sel) => {
                            let label = crate::keymap::code_from_name(sel)
                                .map(crate::keymap::physical_key_label)
                                .unwrap_or_else(|| sel.clone());
                            ui.label(RichText::new(format!("選択中: {label} ({sel}) — 下の割当先ボタンを押してください")).strong());
                            // 現在の割当 (プリセット+リマップ適用後) を添える。
                            let preset = crate::keymap::Preset::from_name(&ed.draft.keyboard_preset)
                                .unwrap_or_default();
                            let command_as = crate::keymap::CommandAs::parse(&ed.draft.command_as)
                                .unwrap_or_default();
                            let current = crate::keymap::effective_table(
                                preset,
                                command_as,
                                &ed.draft.remaps,
                            )
                            .into_iter()
                            .find(|(p, _)| p.eq_ignore_ascii_case(sel))
                            .map(|(_, t)| t);
                            match current {
                                Some(t) => {
                                    ui.label(RichText::new(format!("現在の割当: {t}")).weak());
                                }
                                None => {
                                    ui.label(RichText::new("現在の割当: (プリセットに含まれないキー)").weak());
                                }
                            }
                        }
                        None => {
                            ui.label("先にキーボードの下のボタンから、割当てたいキーを選んでください。");
                        }
                    }
                    ui.label(
                        RichText::new("凡例: 通常ボタン = プリセット通り / 茶色ボタン = リマップ済み (右の → が現在の割当先) / 青ボタン = 選択中")
                            .weak()
                            .small(),
                    );
                    ui.horizontal(|ui| {
                        if ui
                            .selectable_label(ed.shift_mode, "Shift割当モード")
                            .on_hover_text("ONのとき、割当先ボタンはShiftを押しながら使う側 (base|shifted の shifted) を設定します")
                            .clicked()
                        {
                            ed.shift_mode = !ed.shift_mode;
                        }
                        if ed.shift_mode {
                            ui.label(RichText::new("Shift押下時の割当を設定中…").color(Color32::from_rgb(120, 200, 120)));
                        }
                    });
                    for (row_label, keys) in visual_keyboard_rows() {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(RichText::new(*row_label).weak());
                            for code in *keys {
                                let name = crate::keymap::key_code_name(*code);
                                let is_sel = ed.selected_physical.as_deref() == Some(name.as_str());
                                let remapped = ed
                                    .draft
                                    .remaps
                                    .iter()
                                    .find(|(k, _)| k.eq_ignore_ascii_case(&name))
                                    .map(|(_, v)| remap_short_label(v));
                                let text = match &remapped {
                                    Some(t) => {
                                        format!("{} →{t}", crate::keymap::physical_key_label(*code))
                                    }
                                    None => crate::keymap::physical_key_label(*code),
                                };
                                let mut btn = egui::Button::new(RichText::new(text))
                                    .min_size(egui::vec2(40.0, 26.0));
                                if is_sel {
                                    btn = btn.fill(Color32::from_rgb(38, 94, 160));
                                } else if remapped.is_some() {
                                    btn = btn.fill(Color32::from_rgb(112, 78, 28));
                                }
                                if ui.add(btn).clicked() {
                                    ed.selected_physical = Some(name);
                                }
                            }
                        });
                    }
                    ui.separator();
                    ui.label(RichText::new("割当先を選ぶ:").strong());
                    let has_sel = ed.selected_physical.is_some();
                    for (group_label, targets) in VISUAL_TARGET_GROUPS {
                        ui.label(RichText::new(*group_label).weak().small());
                        ui.horizontal_wrapped(|ui| {
                            for (label, target) in *targets {
                                if ui
                                    .add_enabled(has_sel, egui::Button::new(*label))
                                    .on_hover_text(*target)
                                    .clicked()
                                {
                                    if let Some(sel) = ed.selected_physical.clone() {
                                        if ed.shift_mode {
                                            let preset = crate::keymap::Preset::from_name(
                                                &ed.draft.keyboard_preset,
                                            )
                                            .unwrap_or_default();
                                            crate::keymap::apply_shifted_remap(
                                                &mut ed.draft.remaps,
                                                preset,
                                                &sel,
                                                target,
                                            );
                                            ed.shift_mode = false;
                                        } else {
                                            crate::keymap::apply_remap(&mut ed.draft.remaps, &sel, target);
                                        }
                                        ed.selected_physical = None;
                                    }
                                }
                            }
                        });
                    }
                    if let Some(sel) = ed.selected_physical.clone() {
                        if ui.button("選択中キーの割当を解除").clicked() {
                            crate::keymap::remove_remap(&mut ed.draft.remaps, &sel);
                            ed.selected_physical = None;
                            ed.shift_mode = false;
                        }
                    }
                });

                // Custom remaps: physical key (dropdown / key capture) →
                // keysym name or 0x… hex. Invalid rows are highlighted here
                // and skipped at runtime by `Keymap::new` (warning banner).
                ui.collapsing("キーリマップ (上級者向け)", |ui| {
                    let mut to_remove: Option<usize> = None;
                    // Duplicate physical keys: the later row wins at runtime.
                    let mut name_counts: std::collections::HashMap<String, usize> =
                        std::collections::HashMap::new();
                    for (k, _) in ed.draft.remaps.iter() {
                        *name_counts.entry(k.clone()).or_insert(0) += 1;
                    }
                    let groups = crate::keymap::physical_key_groups();
                    for (i, (k, v)) in ed.draft.remaps.iter_mut().enumerate() {
                        let (phys_ok, target_ok) = remap_row_valid(k, v);
                        let dup = name_counts.get(k.as_str()).copied().unwrap_or(0) > 1;
                        let capturing_this = self.capturing_remap_row == Some(i);
                        ui.horizontal(|ui| {
                            // Physical-key selector: winit KeyCode names,
                            // grouped (letters / digits / F-keys / nav /
                            // numpad / media / JIS…).
                            let phys_color = if phys_ok && !dup {
                                ui.visuals().text_color()
                            } else {
                                Color32::from_rgb(240, 110, 110)
                            };
                            ComboBox::from_id_salt(("remap_phys", i))
                                .width(122.0)
                                .selected_text(
                                    RichText::new(k.clone()).color(phys_color),
                                )
                                .show_ui(ui, |ui| {
                                    for (gi, (label, keys)) in groups.iter().enumerate() {
                                        if gi > 0 {
                                            ui.separator();
                                        }
                                        ui.strong(*label);
                                        for code in *keys {
                                            let name = crate::keymap::key_code_name(*code);
                                            let shown = format!(
                                                "{} ({name})",
                                                crate::keymap::physical_key_label(*code)
                                            );
                                            if ui
                                                .selectable_label(*k == name, shown)
                                                .clicked()
                                            {
                                                *k = name;
                                            }
                                        }
                                    }
                                });
                            // Target: keysym name or 0x… hex.
                            ui.add(
                                egui::TextEdit::singleline(v)
                                    .desired_width(122.0)
                                    .hint_text("ctrl_l / 0x1008FF13")
                                    .text_color(if target_ok {
                                        ui.visuals().text_color()
                                    } else {
                                        Color32::from_rgb(240, 110, 110)
                                    }),
                            );
                            // Capture: the next physical key press fills the
                            // row's physical key (Esc cancels).
                            let cap = if capturing_this { "⏺ 記録中…" } else { "記録" };
                            if ui
                                .button(cap)
                                .on_hover_text(
                                    "次に押す物理キーを左側に設定します (Escでキャンセル)",
                                )
                                .clicked()
                            {
                                self.capturing_remap_row = if capturing_this { None } else { Some(i) };
                            }
                            if ui.small_button("×").on_hover_text("この行を削除").clicked() {
                                to_remove = Some(i);
                            }
                        });
                        // Inline per-row warnings.
                        if !phys_ok || !target_ok || dup {
                            let mut msgs: Vec<String> = Vec::new();
                            if !phys_ok {
                                msgs.push(format!("不明な物理キー名 \"{k}\""));
                            }
                            if !target_ok {
                                msgs.push(format!("keysym \"{v}\" を解釈できません (keysym名 または 0x…)"));
                            }
                            if dup {
                                msgs.push("物理キーが他の行と重複 (後の行が優先)".to_string());
                            }
                            ui.label(
                                RichText::new(format!("⚠ {}", msgs.join(" / ")))
                                    .small()
                                    .color(Color32::from_rgb(235, 170, 80)),
                            );
                        }
                    }
                    if let Some(i) = to_remove {
                        ed.draft.remaps.remove(i);
                        // Keep the armed capture row pointing at the right row.
                        self.capturing_remap_row = match self.capturing_remap_row {
                            Some(r) if r == i => None,
                            Some(r) if r > i => Some(r - 1),
                            other => other,
                        };
                    }
                    if ui.button("＋ remapを追加").clicked() {
                        ed.draft.remaps.push(("F13".into(), "0x1008FF13".into()));
                    }
                    if self.capturing_remap_row.is_some() {
                        ui.label(
                            RichText::new("⏺ 次に押す物理キーを記録します… (Escでキャンセル)")
                                .color(Color32::from_rgb(120, 200, 120)),
                        );
                    }
                    ui.label(
                        RichText::new(
                            "左: 物理キー (ドロップダウン/記録)。右: X11 keysym 名 (ctrl_l / kp_enter / muhenkan / xf86audioraisevolume / dead_grave …) または 0x… 数値。\n\
                             Shift押下時の割当は \"base|shifted\" 形式 (例: 2|at) で指定できます。\n\
                             不明な名前の行は実行時に無視されます (該当行はこの通り橙色で表示、他の項目は保存されます)。",
                        )
                        .weak()
                        .small(),
                    );

                    // Effective mapping summary: preset + Command override +
                    // remaps, generated by keymap::effective_table.
                    egui::CollapsingHeader::new("現在の割当表")
                        .default_open(false)
                        .show(ui, |ui| {
                            let preset = crate::keymap::Preset::from_name(&ed.draft.keyboard_preset)
                                .unwrap_or_default();
                            let command_as = crate::keymap::CommandAs::parse(&ed.draft.command_as)
                                .unwrap_or_default();
                            let table = crate::keymap::effective_table(
                                preset,
                                command_as,
                                &ed.draft.remaps,
                            );
                            egui::ScrollArea::both().max_height(180.0).show(ui, |ui| {
                                let mut text = String::new();
                                for (phys, target) in &table {
                                    text.push_str(&format!("{phys:<16} → {target}\n"));
                                }
                                if text.is_empty() {
                                    text.push_str("(割り当てなし)\n");
                                }
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(text).monospace().size(11.0),
                                    )
                                    .wrap_mode(egui::TextWrapMode::Extend),
                                );
                            });
                        });
                });
                    });

                if let Some(err) = &ed.error {
                    ui.label(RichText::new(err.clone()).color(Color32::from_rgb(220, 90, 90)));
                }
                ui.separator();
                ui.horizontal(|ui| {
                    if ui.button("保存").clicked() {
                        match self.apply_editor(ed.clone()) {
                            Ok(()) => ed.open = false,
                            Err(e) => ed.error = Some(e),
                        }
                    }
                    if ui.button("キャンセル").clicked() {
                        ed.open = false;
                    }
                });
            });
        ed.open = open;
        if open {
            self.editor = Some(ed);
        } else {
            // Editor closed (保存/キャンセル/×): disarm any key capture.
            self.capturing_remap_row = None;
        }
    }

    fn apply_editor(&mut self, ed: Editor) -> Result<(), String> {
        ed.draft.is_valid()?;
        let Some(idx) = ed.index else { return Ok(()) };
        if self
            .cfg
            .profiles
            .iter()
            .enumerate()
            .any(|(i, p)| i != idx && p.name == ed.draft.name)
        {
            return Err(format!("名前 \"{}\" は既に使われています", ed.draft.name));
        }
        let old_name = self.cfg.profiles[idx].name.clone();
        // Persist password (only when the user typed one).
        if !ed.password.is_empty() {
            self.store_password(&old_name, &ed.draft.name, &ed.password)?;
        } else if old_name != ed.draft.name {
            // Renaming without retyping: migrate the stored password.
            if let Ok(Some(pw)) = self.store.get_password(&old_name) {
                self.store.set_password(&ed.draft.name, &pw)?;
                let _ = self.store.delete_password(&old_name);
            }
            if let Some(pw) = self.session_passwords.remove(&old_name) {
                self.session_passwords.insert(ed.draft.name.clone(), pw);
            }
        }
        self.cfg.profiles[idx] = ed.draft.clone();
        self.cfg.selected = Some(ed.draft.name.clone());
        self.save_config()?;
        Ok(())
    }

    /// Store the password in the secret store; on keyring failure keep it in
    /// session memory (the UI warning is already visible).
    fn store_password(
        &mut self,
        old_name: &str,
        new_name: &str,
        password: &str,
    ) -> Result<(), String> {
        let mut stored = false;
        if matches!(self.store.health(), crate::secrets::StoreHealth::Ok) {
            match self.store.set_password(new_name, password) {
                Ok(()) => stored = true,
                Err(e) => self.push_warning(format!("パスワードの保存に失敗: {e}")),
            }
            if old_name != new_name {
                let _ = self.store.delete_password(old_name);
            }
        }
        if !stored {
            // Session-only fallback (never persisted).
            self.session_passwords
                .insert(new_name.to_string(), password.to_string());
        }
        Ok(())
    }

    /// Password lookup: keyring first, then session memory.
    fn lookup_password(&mut self, profile: &str) -> Option<String> {
        match self.store.get_password(profile) {
            Ok(Some(p)) => Some(p),
            Ok(None) => self.session_passwords.get(profile).cloned(),
            Err(e) => {
                self.push_warning(format!("パスワードの取得に失敗: {e}"));
                self.session_passwords.get(profile).cloned()
            }
        }
    }

    pub fn connect_selected(&mut self) {
        let Some(name) = self.cfg.selected.clone() else {
            return;
        };
        let Some(profile) = self.cfg.profiles.iter().find(|p| p.name == name).cloned() else {
            return;
        };
        if let Err(e) = profile.is_valid() {
            self.push_warning(format!("接続できません: {e}"));
            return;
        }
        let password = self.lookup_password(&profile.name);
        let km_cfg: KeymapConfig = profile.keymap_config();
        let km = Keymap::new(&km_cfg);
        self.keymap_warnings = km.warnings.clone();
        self.keymap = Some(km);
        self.active_profile = Some(profile.name.clone());
        self.scale = profile.scale;
        self.wheel.multiplier = profile.wheel_mult();
        // Clipboard is always shared while connected (no per-profile
        // opt-out); `profile.clipboard_sync` is retained in the config file
        // for compatibility but no longer gates runtime behaviour.
        self.clipboard.set_enabled(true);
        self.clipboard.clear();
        self.conn = ConnState::Connecting;
        self.last_error = None;
        self.net.send(NetCommand::Connect {
            host: profile.host.clone(),
            port: profile.port,
            password,
            auto_reconnect: profile.auto_reconnect,
        });
    }

    fn delete_selected(&mut self) {
        let Some(name) = self.cfg.selected.clone() else {
            return;
        };
        if self.cfg.profiles.len() <= 1 {
            self.push_warning("最後のプロファイルは削除できません".into());
            return;
        }
        let _ = self.store.delete_password(&name);
        self.session_passwords.remove(&name);
        self.cfg.profiles.retain(|p| p.name != name);
        self.cfg.selected = self.cfg.profiles.first().map(|p| p.name.clone());
        self.save_config_quiet();
    }

    /// Open a new OS window (a fresh process of this same binary) preselected
    /// with the currently selected profile and auto-connected, so several
    /// servers can be operated at the same time in separate windows.
    /// Each window owns its connection, keymap and GL surface; the child
    /// runs with `--child-window` and never writes the shared config file.
    pub fn spawn_new_window(&mut self) {
        let exe = match std::env::current_exe() {
            Ok(p) => p,
            Err(e) => {
                self.push_warning(format!("新規ウィンドウを起動できません: {e}"));
                return;
            }
        };
        let mut cmd = std::process::Command::new(exe);
        cmd.arg("--child-window");
        if let Some(name) = self.cfg.selected.clone() {
            cmd.arg("--profile").arg(&name);
        }
        cmd.arg("--connect");
        match cmd.spawn() {
            Ok(_) => log::info!("spawned new window process"),
            Err(e) => self.push_warning(format!("新規ウィンドウの起動に失敗: {e}")),
        }
    }

    pub fn save_config(&mut self) -> Result<(), String> {
        // Child windows (「＋新規ウィンドウ」) must not persist: with several
        // windows open, a stale in-memory copy would overwrite the primary
        // window's settings. The primary window owns the config file.
        if self.child_window {
            return Ok(());
        }
        // Explicitly never write passwords; Profile has no such field.
        crate::profile::save(&self.cfg)
    }

    fn save_config_quiet(&mut self) {
        if let Err(e) = self.save_config() {
            self.push_warning(format!("設定の保存に失敗: {e}"));
        }
    }

    /// App teardown: release inputs and disconnect.
    pub fn on_exit(&mut self) {
        self.release_all_inputs();
        self.net.send(NetCommand::Disconnect);
        self.net.send(NetCommand::Quit);
        let _ = self.save_config();
    }
}

#[cfg(test)]
mod editor_tests {
    use super::*;
    use winit::keyboard::KeyCode;

    fn editor_with_remaps(remaps: Vec<(String, String)>) -> Editor {
        let mut draft = Profile::new("test");
        draft.remaps = remaps;
        Editor {
            open: true,
            is_new: false,
            index: Some(0),
            draft,
            password: String::new(),
            error: None,
            selected_physical: None,
            shift_mode: false,
        }
    }

    #[test]
    fn editor_capture_fills_physical_key_keeps_target() {
        let mut ed = editor_with_remaps(vec![
            ("F13".into(), "0x1008FF13".into()),
            ("KeyA".into(), "ctrl_l".into()),
        ]);
        // Capture CapsLock into row 0: physical name is set, target kept.
        assert!(ed.capture_physical_key(0, KeyCode::CapsLock));
        assert_eq!(ed.draft.remaps[0].0, "CapsLock");
        assert_eq!(ed.draft.remaps[0].1, "0x1008FF13");
        // JIS key names are preserved verbatim.
        assert!(ed.capture_physical_key(1, KeyCode::NonConvert));
        assert_eq!(ed.draft.remaps[1].0, "NonConvert");
        // And the captured name round-trips through the runtime decoder.
        assert_eq!(
            crate::keymap::code_from_name(&ed.draft.remaps[0].0),
            Some(KeyCode::CapsLock)
        );
    }

    #[test]
    fn editor_capture_out_of_range_row_fails() {
        let mut ed = editor_with_remaps(vec![("KeyA".into(), "ctrl_l".into())]);
        assert!(!ed.capture_physical_key(1, KeyCode::KeyB));
        assert!(!ed.capture_physical_key(99, KeyCode::KeyB));
        assert_eq!(ed.draft.remaps[0].0, "KeyA");
    }

    #[test]
    fn visual_picker_targets_and_rows_are_valid() {
        // Every target button must decode to a real keysym; groups labelled.
        let mut target_count = 0;
        for (group, targets) in VISUAL_TARGET_GROUPS {
            assert!(!group.is_empty() && !targets.is_empty());
            for (label, target) in *targets {
                target_count += 1;
                assert!(!label.is_empty());
                assert!(
                    crate::keymap::parse_keysym(target).is_some(),
                    "visual target {label} ({target}) must parse"
                );
            }
        }
        assert!(
            target_count >= 20,
            "picker should offer a useful target set"
        );
        // Short labels for the picker annotations.
        assert_eq!(remap_short_label("ctrl_l"), "control_l");
        assert_eq!(remap_short_label("ctrl_l|alt_l"), "control_l|alt_l");
        assert_eq!(remap_short_label("2|at"), "2|at");
        // Physical rows: no duplicates, every key round-trips.
        let mut seen = std::collections::HashSet::new();
        for (_, keys) in visual_keyboard_rows() {
            for code in *keys {
                assert!(seen.insert(*code), "{code:?} duplicated in visual rows");
                assert_eq!(
                    crate::keymap::code_from_name(&crate::keymap::key_code_name(*code)),
                    Some(*code)
                );
            }
        }
        // The keys users most often look for are present.
        for code in [
            KeyCode::CapsLock,
            KeyCode::NonConvert,
            KeyCode::Convert,
            KeyCode::IntlYen,
            KeyCode::SuperLeft,
            KeyCode::AltLeft,
            KeyCode::ControlLeft,
            KeyCode::Space,
        ] {
            assert!(seen.contains(&code), "{code:?} missing from visual rows");
        }
    }

    #[test]
    fn remap_row_validation_flags() {
        // (physical, target) → (phys_ok, target_ok)
        assert_eq!(remap_row_valid("KeyA", "ctrl_l"), (true, true));
        assert_eq!(remap_row_valid("keya", "0x1008FF13"), (true, true));
        assert_eq!(remap_row_valid("NonConvert", "muhenkan"), (true, true));
        assert_eq!(remap_row_valid("NoSuchKey", "ctrl_l"), (false, true));
        assert_eq!(remap_row_valid("KeyA", "not_a_keysym"), (true, false));
        assert_eq!(remap_row_valid("KeyA", ""), (true, false));
        assert_eq!(remap_row_valid("", "ctrl_l"), (false, true));
        // Valid JIS physical names and dead-key targets.
        assert_eq!(remap_row_valid("IntlYen", "dead_grave"), (true, true));
        // Shift-level form is valid; a bad shifted half invalidates the row.
        assert_eq!(remap_row_valid("Digit2", "2|at"), (true, true));
        assert_eq!(remap_row_valid("Digit2", "2|bogus"), (true, false));
    }
}

#[cfg(test)]
mod clipboard_tests {
    use super::*;

    #[test]
    fn always_on_sync_forwards_new_local_text_once() {
        let mut c = ClipboardSync::new(true);
        assert_eq!(c.on_local("hello"), Some("hello".to_string()));
        // Polling again with unchanged clipboard: no duplicate send.
        assert_eq!(c.on_local("hello"), None);
        // A fresh copy is forwarded.
        assert_eq!(c.on_local("next"), Some("next".to_string()));
    }

    #[test]
    fn server_text_is_applied_and_not_echoed_back() {
        let mut c = ClipboardSync::new(true);
        assert_eq!(c.on_server("from server"), Some("from server".to_string()));
        // A repeat arrival is applied again (latest event wins — another
        // window may have changed the OS clipboard in between, and
        // re-applying the same text is harmless).
        assert_eq!(
            c.on_server("from server"),
            Some("from server".to_string()),
            "server arrival always applies"
        );
        // The poll reads back exactly what we just placed locally: the
        // known-value dedup must stop it bouncing back to the server.
        assert_eq!(c.on_local("from server"), None);
    }

    #[test]
    fn sent_text_echo_is_applied_but_not_resent() {
        let mut c = ClipboardSync::new(true);
        assert_eq!(c.on_local("local"), Some("local".to_string()));
        // Server echoes our own text back: applying it is a no-op in
        // content, and the poll must not send it again (loop prevention).
        assert_eq!(c.on_server("local"), Some("local".to_string()));
        assert_eq!(c.on_local("local"), None);
    }

    /// Multi-window convergence: two processes (A→server1, B→server2)
    /// sharing one OS clipboard. Simulated with two `ClipboardSync`
    /// instances plus a shared "OS clipboard" and per-server clipboards.
    /// The regression case is step 3: a text re-copied on server2 after
    /// an intervening local change must still reach server1 (the old
    /// last_received dedup suppressed it on A forever).
    #[test]
    fn clipboard_converges_across_two_connections() {
        let mut a = ClipboardSync::new(true);
        let mut b = ClipboardSync::new(true);
        let mut os = String::new();
        let (mut s1, mut s2) = ("one".to_string(), String::new()); // s1 already holds the server-side copy

        // One poll cycle of a process: OS clipboard → its server.
        fn poll(sync: &mut ClipboardSync, os: &str, server: &mut String) {
            if let Some(t) = sync.on_local(os) {
                *server = t;
            }
        }
        // A server-side copy arriving at a process: → OS clipboard.
        fn receive(sync: &mut ClipboardSync, os: &mut String, text: &str) {
            if let Some(t) = sync.on_server(text) {
                *os = t;
            }
        }
        fn poll_both(
            a: &mut ClipboardSync,
            b: &mut ClipboardSync,
            os: &str,
            s1: &mut String,
            s2: &mut String,
        ) {
            poll(a, os, s1);
            poll(b, os, s2);
        }

        // 1. Copy "one" on server1 → OS clipboard → server2.
        receive(&mut a, &mut os, "one");
        poll_both(&mut a, &mut b, &os, &mut s1, &mut s2);
        assert_eq!(
            (os.as_str(), s1.as_str(), s2.as_str()),
            ("one", "one", "one")
        );

        // 2. Copy "two" locally on this machine → both servers.
        os = "two".to_string();
        poll_both(&mut a, &mut b, &os, &mut s1, &mut s2);
        assert_eq!(
            (os.as_str(), s1.as_str(), s2.as_str()),
            ("two", "two", "two")
        );

        // 3. Copy "one" (again) on server2 → OS clipboard → server1.
        //    (Old dedup: A's last_received was still "one" → suppressed.)
        s2 = "one".to_string();
        receive(&mut b, &mut os, "one");
        poll_both(&mut a, &mut b, &os, &mut s1, &mut s2);
        assert_eq!(
            (os.as_str(), s1.as_str(), s2.as_str()),
            ("one", "one", "one")
        );

        // 4. No further events: polling is stable (no echo loops).
        poll_both(&mut a, &mut b, &os, &mut s1, &mut s2);
        assert_eq!(
            (os.as_str(), s1.as_str(), s2.as_str()),
            ("one", "one", "one")
        );
    }

    #[test]
    fn disabled_and_empty_never_send() {
        let mut c = ClipboardSync::new(false);
        assert_eq!(c.on_local("x"), None);
        assert_eq!(c.on_server("x"), None);
        let mut c = ClipboardSync::new(true);
        assert_eq!(c.on_local(""), None);
        assert_eq!(c.on_server(""), None);
    }
}
