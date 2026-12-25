//! Keyboard mapping: physical key (winit `PhysicalKey::Code` / `KeyCode`) →
//! X11 keysym, per keyboard preset, with user remaps, pressed-key tracking and
//! release-all.
//!
//! The input source is the *physical* key so that mapping is independent of the
//! local layout: e.g. with the `jp106` preset the key at the US `BracketLeft`
//! position (printed `@` on JIS) sends keysym `at`. This matches how VNC
//! clients talk to an X server whose layout matches the selected preset.

pub mod keysyms;
pub mod presets;

use std::collections::HashMap;

use winit::keyboard::{KeyCode, ModifiersState};

pub use presets::Preset;

/// Where the physical Command key (⌘ / Super) is sent on the `apple_jp` preset.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum CommandAs {
    /// ⌘ → Super_L / Super_R (default; remote sees a "Windows" key).
    #[default]
    Super,
    /// ⌘ → Control_L / Control_R (remote sees Ctrl; handy for copy/paste).
    Ctrl,
}

impl CommandAs {
    pub fn as_str(self) -> &'static str {
        match self {
            CommandAs::Super => "super",
            CommandAs::Ctrl => "ctrl",
        }
    }
    pub fn parse(s: &str) -> Option<CommandAs> {
        match s {
            "super" => Some(CommandAs::Super),
            "ctrl" => Some(CommandAs::Ctrl),
            _ => None,
        }
    }
}

/// Per-profile keyboard settings.
#[derive(Clone, Debug)]
pub struct KeymapConfig {
    pub preset: Preset,
    pub command_as: CommandAs,
    /// Raw TOML remaps: physical key name → keysym name or `0x…` number.
    /// e.g. `"KeyA" = "ctrl_l"`, `"F13" = "0x1008FF13"`.
    pub remaps: Vec<(String, String)>,
    /// Send `Event::Text`-like input as unicode keysyms (default on, PLAN §B.5).
    pub send_text_as_unicode: bool,
}

impl Default for KeymapConfig {
    fn default() -> Self {
        KeymapConfig {
            preset: Preset::default(),
            command_as: CommandAs::default(),
            remaps: Vec::new(),
            send_text_as_unicode: true,
        }
    }
}

/// Resolved mapping state for one connected session.
pub struct Keymap {
    preset: Preset,
    table: HashMap<KeyCode, presets::Entry>,
    command_as: CommandAs,
    /// User remaps: physical key → (base keysym, Shift-level keysym).
    remaps: HashMap<KeyCode, (u32, Option<u32>)>,
    pub send_text_as_unicode: bool,
    /// Physical keys currently reported down → keysym actually sent.
    pressed: HashMap<KeyCode, u32>,
    /// Local CapsLock toggle state (winit 0.30 ModifiersState has no caps
    /// query). Toggled on each CapsLock press we see; used so letters
    /// produce uppercase keysyms while CapsLock is on, even against
    /// servers that ignore the remote CapsLock toggle.
    caps_on: bool,
    /// Text each currently-held physical key is expected to echo, keyed by
    /// physical key. Kept until the key is *released* (not merely until the
    /// end of the frame): on some platforms the text event for a press can
    /// arrive in a later frame than the key event itself, and clearing the
    /// suppression at frame end let that echo through as a second character
    /// (1文字→2文字 bug). Matching is case-insensitive for ASCII letters so
    /// CapsLock (physical keysym 'a', text 'A') still suppresses correctly.
    suppress_text: HashMap<KeyCode, String>,
    /// Problems found while resolving remaps (shown in the UI, never fatal).
    pub warnings: Vec<String>,
}

impl Keymap {
    /// Resolve a keymap config. Unknown remap names/keysyms produce warnings
    /// (shown in the UI) but never an error that would abort startup.
    pub fn new(cfg: &KeymapConfig) -> Keymap {
        let mut remaps = HashMap::new();
        let mut warnings = Vec::new();
        for (key_name, val) in &cfg.remaps {
            let Some(code) = code_from_name(key_name) else {
                warnings.push(format!(
                    "keymap: 不明な物理キー名 \"{key_name}\" (リマップを無視)"
                ));
                continue;
            };
            let Some(parsed) = parse_remap_value(val) else {
                warnings.push(format!(
                    "keymap: \"{key_name}\" の値 \"{val}\" を keysym として解釈できません (リマップを無視)"
                ));
                continue;
            };
            remaps.insert(code, parsed);
        }
        Keymap {
            preset: cfg.preset,
            table: presets::lookup(cfg.preset),
            command_as: cfg.command_as,
            remaps,
            send_text_as_unicode: cfg.send_text_as_unicode,
            pressed: HashMap::new(),
            caps_on: false,
            suppress_text: HashMap::new(),
            warnings,
        }
    }

    /// Map a physical key event. Returns the keysym down/up events to send.
    /// Keeps the pressed-set so `release_all` can undo everything.
    pub fn handle_key(
        &mut self,
        code: KeyCode,
        pressed: bool,
        modifiers: ModifiersState,
    ) -> Vec<(u32, bool)> {
        let Some(keysym) = self.map_keysym(code, modifiers) else {
            return Vec::new();
        };
        if pressed {
            if self.pressed.contains_key(&code) {
                // Duplicate press (should not happen); ignore to avoid stuck keys.
                return Vec::new();
            }
            if code == KeyCode::CapsLock {
                self.caps_on = !self.caps_on;
            }
            self.pressed.insert(code, keysym);
        } else {
            // Release must use the keysym that was actually sent at press time
            // (preset/remap may have changed meanwhile).
            match self.pressed.remove(&code) {
                Some(sent) => {
                    self.suppress_text.remove(&code);
                    return vec![(sent, false)];
                }
                None => return Vec::new(), // we never saw the press
            }
        }
        let expected = text_for_code(code, keysym);
        if !expected.is_empty() {
            self.suppress_text.insert(code, expected);
        }
        vec![(keysym, true)]
    }

    /// Map text input (winit `Ime::Commit` or `KeyEvent.text`) to unicode
    /// keysyms. Skips characters already covered by a currently-held physical
    /// key (see `suppress_text`), so one physical press never becomes two
    /// characters on the remote — even when the text event lands a frame
    /// after the key event. ASCII letter matching is case-insensitive
    /// (CapsLock: keysym 'a' vs text 'A').
    ///
    /// Note: this layer can only suppress echoes whose character matches the
    /// keysym we sent. When the *local* layout differs from the preset
    /// (e.g. local US '[' echoed for a JIS '@' key), the character differs;
    /// `App` therefore additionally suppresses the whole text event that
    /// belongs to a handled physical press (see `App::on_text`).
    pub fn handle_text(&mut self, text: &str) -> Vec<(u32, bool)> {
        if !self.send_text_as_unicode {
            return Vec::new();
        }
        let mut out = Vec::new();
        for c in text.chars() {
            if c.is_control() {
                continue;
            }
            if self.consume_suppressed(c) {
                continue;
            }
            let keysym = c as u32;
            out.push((keysym, true));
            out.push((keysym, false));
        }
        out
    }

    /// If any held key's expected echo contains `c` (exact match first, then
    /// ASCII case-insensitive), remove one occurrence and return true.
    fn consume_suppressed(&mut self, c: char) -> bool {
        let find_pos = |s: &str, exact: bool| -> Option<(usize, usize)> {
            for (idx, ch) in s.char_indices() {
                let hit = if exact {
                    ch == c
                } else {
                    ch.eq_ignore_ascii_case(&c)
                };
                if hit {
                    return Some((idx, ch.len_utf8()));
                }
            }
            None
        };
        for exact in [true, false] {
            // Collect first to keep the borrow checker happy.
            let hit_key = self
                .suppress_text
                .iter()
                .find_map(|(code, s)| find_pos(s, exact).map(|p| (*code, p)));
            if let Some((code, (idx, len))) = hit_key {
                if let Some(s) = self.suppress_text.get_mut(&code) {
                    s.replace_range(idx..idx + len, "");
                    if s.is_empty() {
                        self.suppress_text.remove(&code);
                    }
                }
                return true;
            }
        }
        false
    }

    /// Per-frame bookkeeping hook kept for call-site compatibility. Text
    /// suppression intentionally does **not** expire here any more: it lives
    /// until the owning key is released (see `suppress_text`), otherwise a
    /// text event arriving after this frame boundary would duplicate the
    /// character. Stale entries cannot accumulate because every release and
    /// `release_all` clears them.
    pub fn end_frame(&mut self) {}

    /// Release everything we believe is pressed (focus loss, disconnect, exit).
    /// Emits one keysym-release per pressed key, then clears the set.
    pub fn release_all(&mut self) -> Vec<(u32, bool)> {
        let events: Vec<(u32, bool)> = self.pressed.values().copied().map(|k| (k, false)).collect();
        self.pressed.clear();
        self.suppress_text.clear();
        events
    }

    /// Number of tracked pressed keys (also used by unit tests).
    #[allow(dead_code)] // public introspection API
    pub fn pressed_count(&self) -> usize {
        self.pressed.len()
    }

    /// Is this physical key currently tracked as pressed? (unit tests)
    #[allow(dead_code)]
    pub fn is_pressed(&self, code: KeyCode) -> bool {
        self.pressed.contains_key(&code)
    }

    /// Update preset/command-as/remaps live (while disconnected or on config
    /// change). Pressed-key tracking is preserved so a later release uses the
    /// keysym that was actually sent (no stuck keys).
    #[allow(dead_code)] // exercised via unit tests; available for live reconfig
    pub fn reconfigure(&mut self, cfg: &KeymapConfig) {
        let mut new = Keymap::new(cfg);
        new.caps_on = self.caps_on;
        new.pressed = std::mem::take(&mut self.pressed);
        new.suppress_text = std::mem::take(&mut self.suppress_text);
        *self = new;
    }

    fn map_keysym(&mut self, code: KeyCode, modifiers: ModifiersState) -> Option<u32> {
        // Effective Shift: the modifiers snapshot can lag the physical
        // Shift press by one event (ModifiersChanged ordering differs per
        // platform), so also consult the keys we already track as held.
        // Without this, Shift+A could be mapped before the snapshot knew
        // Shift was down and arrived as lowercase 'a'.
        // Consult the keysyms actually sent, not physical codes: a
        // physical Shift remapped to Ctrl must not uppercase.
        let shift_held = modifiers.shift_key()
            || self
                .pressed
                .values()
                .any(|k| *k == keysyms::SHIFT_L || *k == keysyms::SHIFT_R);
        // User remap wins over the preset table (per PLAN §B.5). A remap may
        // carry a Shift level ("base|shifted"): with Shift held it sends the
        // shifted keysym instead of the base (falling back to base).
        if let Some((base, shifted)) = self.remaps.get(&code).copied() {
            return Some(if shift_held {
                shifted.unwrap_or(base)
            } else {
                base
            });
        }
        // Apple presets: Command → Super or Ctrl, selectable. (Kept in sync
        // with `effective_table` below: non-Apple presets ignore command_as.)
        if self.preset.is_apple() && self.command_as == CommandAs::Ctrl {
            match code {
                KeyCode::SuperLeft => return Some(keysyms::CONTROL_L),
                KeyCode::SuperRight => return Some(keysyms::CONTROL_R),
                _ => {}
            }
        }
        let entry = self.table.get(&code)?;
        // CapsLock uppercases letters only (never symbols): when CapsLock
        // is on, a letter key sends its Shift level (the uppercase
        // keysym) even without Shift held.
        let caps_letter =
            self.caps_on && char::from_u32(entry.base).is_some_and(|c| c.is_ascii_lowercase());
        if shift_held || caps_letter {
            Some(entry.shifted.unwrap_or(entry.base))
        } else {
            Some(entry.base)
        }
    }
}

/// What printable text a physical key would produce, for text-event
/// de-duplication. Letters: the character per preset base keysym.
fn text_for_code(_code: KeyCode, keysym: u32) -> String {
    if keysym <= 0xff {
        char::from_u32(keysym)
            .map(|c| c.to_string())
            .unwrap_or_default()
    } else {
        String::new()
    }
}

/// Resolve `0x…` hex / decimal / named keysym values for `[keymap]` remaps.
pub fn parse_keysym(val: &str) -> Option<u32> {
    let v = val.trim();
    if let Some(hex) = v.strip_prefix("0x").or_else(|| v.strip_prefix("0X")) {
        return u32::from_str_radix(hex, 16).ok();
    }
    // A single character is that character's keysym ('2' = 0x32, 'A' = 0x41),
    // not a decimal number (for digits) and not lowercased (for letters).
    // Without this, `keysym_label` output did not round-trip through the
    // parser, and "a|A" shifted remaps were impossible to write.
    let mut chars = v.chars();
    if let (Some(c), None) = (chars.next(), chars.next()) {
        if !c.is_control() {
            return Some(c as u32);
        }
    }
    if v.chars().all(|c| c.is_ascii_digit()) && !v.is_empty() {
        return v.parse::<u32>().ok();
    }
    keysyms::from_name(&v.to_lowercase())
}

/// Parse a remap target value: either a single keysym (`"ctrl_l"`,
/// `"0x1008FF13"`) or a base|shifted pair (`"2|at"`, `"a|A"`) giving the
/// keysym sent while Shift is held. Returns `(base, shifted)`. A pair with
/// an unparsable half (or an empty base) is invalid as a whole, so a typo'd
/// Shift level disables the row with a warning instead of half-applying.
pub fn parse_remap_value(val: &str) -> Option<(u32, Option<u32>)> {
    let v = val.trim();
    match v.split_once('|') {
        None => parse_keysym(v).map(|b| (b, None)),
        Some((base_s, shifted_s)) => {
            let base = parse_keysym(base_s.trim())?;
            let shifted_s = shifted_s.trim();
            let shifted = if shifted_s.is_empty() {
                None
            } else {
                Some(parse_keysym(shifted_s)?)
            };
            Some((base, shifted))
        }
    }
}

/// Physical key name → `winit::keyboard::KeyCode` (case-insensitive).
/// Names are the W3C `KeyboardEvent.code` values, e.g. `KeyA`, `Digit3`,
/// `F13`, `NonConvert`, `IntlYen`, `NumpadEnter`.
pub fn code_from_name(name: &str) -> Option<KeyCode> {
    const ALL: &[KeyCode] = &[
        KeyCode::Backquote,
        KeyCode::Backslash,
        KeyCode::BracketLeft,
        KeyCode::BracketRight,
        KeyCode::Comma,
        KeyCode::Digit0,
        KeyCode::Digit1,
        KeyCode::Digit2,
        KeyCode::Digit3,
        KeyCode::Digit4,
        KeyCode::Digit5,
        KeyCode::Digit6,
        KeyCode::Digit7,
        KeyCode::Digit8,
        KeyCode::Digit9,
        KeyCode::Equal,
        KeyCode::IntlBackslash,
        KeyCode::IntlRo,
        KeyCode::IntlYen,
        KeyCode::KeyA,
        KeyCode::KeyB,
        KeyCode::KeyC,
        KeyCode::KeyD,
        KeyCode::KeyE,
        KeyCode::KeyF,
        KeyCode::KeyG,
        KeyCode::KeyH,
        KeyCode::KeyI,
        KeyCode::KeyJ,
        KeyCode::KeyK,
        KeyCode::KeyL,
        KeyCode::KeyM,
        KeyCode::KeyN,
        KeyCode::KeyO,
        KeyCode::KeyP,
        KeyCode::KeyQ,
        KeyCode::KeyR,
        KeyCode::KeyS,
        KeyCode::KeyT,
        KeyCode::KeyU,
        KeyCode::KeyV,
        KeyCode::KeyW,
        KeyCode::KeyX,
        KeyCode::KeyY,
        KeyCode::KeyZ,
        KeyCode::Minus,
        KeyCode::Period,
        KeyCode::Quote,
        KeyCode::Semicolon,
        KeyCode::Slash,
        KeyCode::AltLeft,
        KeyCode::AltRight,
        KeyCode::Backspace,
        KeyCode::CapsLock,
        KeyCode::ContextMenu,
        KeyCode::ControlLeft,
        KeyCode::ControlRight,
        KeyCode::Enter,
        KeyCode::SuperLeft,
        KeyCode::SuperRight,
        KeyCode::ShiftLeft,
        KeyCode::ShiftRight,
        KeyCode::Space,
        KeyCode::Tab,
        KeyCode::Convert,
        KeyCode::KanaMode,
        KeyCode::Lang1,
        KeyCode::Lang2,
        KeyCode::Lang3,
        KeyCode::Lang4,
        KeyCode::Lang5,
        KeyCode::NonConvert,
        KeyCode::Delete,
        KeyCode::End,
        KeyCode::Help,
        KeyCode::Home,
        KeyCode::Insert,
        KeyCode::PageDown,
        KeyCode::PageUp,
        KeyCode::ArrowDown,
        KeyCode::ArrowLeft,
        KeyCode::ArrowRight,
        KeyCode::ArrowUp,
        KeyCode::NumLock,
        KeyCode::Numpad0,
        KeyCode::Numpad1,
        KeyCode::Numpad2,
        KeyCode::Numpad3,
        KeyCode::Numpad4,
        KeyCode::Numpad5,
        KeyCode::Numpad6,
        KeyCode::Numpad7,
        KeyCode::Numpad8,
        KeyCode::Numpad9,
        KeyCode::NumpadAdd,
        KeyCode::NumpadBackspace,
        KeyCode::NumpadClear,
        KeyCode::NumpadClearEntry,
        KeyCode::NumpadComma,
        KeyCode::NumpadDecimal,
        KeyCode::NumpadDivide,
        KeyCode::NumpadEnter,
        KeyCode::NumpadEqual,
        KeyCode::NumpadHash,
        KeyCode::NumpadMemoryAdd,
        KeyCode::NumpadMemoryClear,
        KeyCode::NumpadMemoryRecall,
        KeyCode::NumpadMemoryStore,
        KeyCode::NumpadMemorySubtract,
        KeyCode::NumpadMultiply,
        KeyCode::NumpadParenLeft,
        KeyCode::NumpadParenRight,
        KeyCode::NumpadStar,
        KeyCode::NumpadSubtract,
        KeyCode::Escape,
        KeyCode::Fn,
        KeyCode::FnLock,
        KeyCode::PrintScreen,
        KeyCode::ScrollLock,
        KeyCode::Pause,
        KeyCode::BrowserBack,
        KeyCode::BrowserFavorites,
        KeyCode::BrowserForward,
        KeyCode::BrowserHome,
        KeyCode::BrowserRefresh,
        KeyCode::BrowserSearch,
        KeyCode::BrowserStop,
        KeyCode::Eject,
        KeyCode::LaunchApp1,
        KeyCode::LaunchApp2,
        KeyCode::LaunchMail,
        KeyCode::MediaPlayPause,
        KeyCode::MediaSelect,
        KeyCode::MediaStop,
        KeyCode::MediaTrackNext,
        KeyCode::MediaTrackPrevious,
        KeyCode::Power,
        KeyCode::Sleep,
        KeyCode::AudioVolumeDown,
        KeyCode::AudioVolumeMute,
        KeyCode::AudioVolumeUp,
        KeyCode::WakeUp,
        KeyCode::Meta,
        KeyCode::Hyper,
        KeyCode::Turbo,
        KeyCode::Abort,
        KeyCode::Resume,
        KeyCode::Suspend,
        KeyCode::Again,
        KeyCode::Copy,
        KeyCode::Cut,
        KeyCode::Find,
        KeyCode::Open,
        KeyCode::Paste,
        KeyCode::Props,
        KeyCode::Select,
        KeyCode::Undo,
        KeyCode::Hiragana,
        KeyCode::Katakana,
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
        KeyCode::F13,
        KeyCode::F14,
        KeyCode::F15,
        KeyCode::F16,
        KeyCode::F17,
        KeyCode::F18,
        KeyCode::F19,
        KeyCode::F20,
        KeyCode::F21,
        KeyCode::F22,
        KeyCode::F23,
        KeyCode::F24,
    ];
    let want = name.trim().to_ascii_lowercase();
    ALL.iter()
        .find(|c| format!("{c:?}").to_ascii_lowercase() == want)
        .copied()
}

/// Canonical physical-key name (the `Debug` spelling = W3C
/// `KeyboardEvent.code`, e.g. `"KeyA"`, `"NonConvert"`). Used by the remap
/// editor, the key-capture feature and `effective_table`; always decodable
/// via [`code_from_name`].
pub fn key_code_name(code: KeyCode) -> String {
    format!("{code:?}")
}

/// Groups of physical keys for the remap editor dropdown: (label, keys).
/// Every entry round-trips through `code_from_name(key_code_name(code))`.
pub fn physical_key_groups() -> &'static [(&'static str, &'static [KeyCode])] {
    &[
        ("文字", LETTER_KEYS),
        ("数字", DIGIT_KEYS),
        ("記号", PUNCT_KEYS),
        ("修飾・ロック", MODIFIER_KEYS),
        ("ファンクション", FUNCTION_KEYS),
        ("ナビゲーション", NAV_KEYS),
        ("テンキー", NUMPAD_KEYS),
        ("メディア・ブラウザ", MEDIA_KEYS),
        ("JIS・Intl", JIS_KEYS),
        ("その他", OTHER_KEYS),
    ]
}

const LETTER_KEYS: &[KeyCode] = &[
    KeyCode::KeyA,
    KeyCode::KeyB,
    KeyCode::KeyC,
    KeyCode::KeyD,
    KeyCode::KeyE,
    KeyCode::KeyF,
    KeyCode::KeyG,
    KeyCode::KeyH,
    KeyCode::KeyI,
    KeyCode::KeyJ,
    KeyCode::KeyK,
    KeyCode::KeyL,
    KeyCode::KeyM,
    KeyCode::KeyN,
    KeyCode::KeyO,
    KeyCode::KeyP,
    KeyCode::KeyQ,
    KeyCode::KeyR,
    KeyCode::KeyS,
    KeyCode::KeyT,
    KeyCode::KeyU,
    KeyCode::KeyV,
    KeyCode::KeyW,
    KeyCode::KeyX,
    KeyCode::KeyY,
    KeyCode::KeyZ,
];
const DIGIT_KEYS: &[KeyCode] = &[
    KeyCode::Digit0,
    KeyCode::Digit1,
    KeyCode::Digit2,
    KeyCode::Digit3,
    KeyCode::Digit4,
    KeyCode::Digit5,
    KeyCode::Digit6,
    KeyCode::Digit7,
    KeyCode::Digit8,
    KeyCode::Digit9,
];
const PUNCT_KEYS: &[KeyCode] = &[
    KeyCode::Backquote,
    KeyCode::Minus,
    KeyCode::Equal,
    KeyCode::BracketLeft,
    KeyCode::BracketRight,
    KeyCode::Backslash,
    KeyCode::Semicolon,
    KeyCode::Quote,
    KeyCode::Comma,
    KeyCode::Period,
    KeyCode::Slash,
];
const MODIFIER_KEYS: &[KeyCode] = &[
    KeyCode::ShiftLeft,
    KeyCode::ShiftRight,
    KeyCode::ControlLeft,
    KeyCode::ControlRight,
    KeyCode::AltLeft,
    KeyCode::AltRight,
    KeyCode::SuperLeft,
    KeyCode::SuperRight,
    KeyCode::CapsLock,
    KeyCode::NumLock,
    KeyCode::ScrollLock,
    KeyCode::Meta,
    KeyCode::Hyper,
];
const FUNCTION_KEYS: &[KeyCode] = &[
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
    KeyCode::F13,
    KeyCode::F14,
    KeyCode::F15,
    KeyCode::F16,
    KeyCode::F17,
    KeyCode::F18,
    KeyCode::F19,
    KeyCode::F20,
    KeyCode::F21,
    KeyCode::F22,
    KeyCode::F23,
    KeyCode::F24,
];
const NAV_KEYS: &[KeyCode] = &[
    KeyCode::Escape,
    KeyCode::Tab,
    KeyCode::Backspace,
    KeyCode::Enter,
    KeyCode::Space,
    KeyCode::Insert,
    KeyCode::Delete,
    KeyCode::Home,
    KeyCode::End,
    KeyCode::PageUp,
    KeyCode::PageDown,
    KeyCode::ArrowLeft,
    KeyCode::ArrowUp,
    KeyCode::ArrowRight,
    KeyCode::ArrowDown,
    KeyCode::PrintScreen,
    KeyCode::Pause,
    KeyCode::ContextMenu,
];
const NUMPAD_KEYS: &[KeyCode] = &[
    KeyCode::Numpad0,
    KeyCode::Numpad1,
    KeyCode::Numpad2,
    KeyCode::Numpad3,
    KeyCode::Numpad4,
    KeyCode::Numpad5,
    KeyCode::Numpad6,
    KeyCode::Numpad7,
    KeyCode::Numpad8,
    KeyCode::Numpad9,
    KeyCode::NumpadDecimal,
    KeyCode::NumpadAdd,
    KeyCode::NumpadSubtract,
    KeyCode::NumpadMultiply,
    KeyCode::NumpadDivide,
    KeyCode::NumpadEnter,
    KeyCode::NumpadEqual,
];
const MEDIA_KEYS: &[KeyCode] = &[
    KeyCode::MediaPlayPause,
    KeyCode::MediaStop,
    KeyCode::MediaTrackNext,
    KeyCode::MediaTrackPrevious,
    KeyCode::AudioVolumeUp,
    KeyCode::AudioVolumeDown,
    KeyCode::AudioVolumeMute,
    KeyCode::BrowserBack,
    KeyCode::BrowserForward,
    KeyCode::BrowserRefresh,
    KeyCode::BrowserHome,
    KeyCode::BrowserSearch,
    KeyCode::BrowserFavorites,
    KeyCode::BrowserStop,
    KeyCode::LaunchMail,
    KeyCode::LaunchApp1,
    KeyCode::LaunchApp2,
    KeyCode::Eject,
    KeyCode::Power,
    KeyCode::Sleep,
    KeyCode::WakeUp,
];
const JIS_KEYS: &[KeyCode] = &[
    KeyCode::IntlRo,
    KeyCode::IntlYen,
    KeyCode::IntlBackslash,
    KeyCode::Convert,
    KeyCode::NonConvert,
    KeyCode::KanaMode,
    KeyCode::Lang1,
    KeyCode::Lang2,
    KeyCode::Lang3,
    KeyCode::Lang4,
    KeyCode::Lang5,
    KeyCode::Hiragana,
    KeyCode::Katakana,
];
const OTHER_KEYS: &[KeyCode] = &[
    KeyCode::Help,
    KeyCode::Fn,
    KeyCode::FnLock,
    KeyCode::NumpadClear,
];

/// Human-readable label for a keysym in the effective-mapping table:
/// table name when available (`control_l`), the character itself for
/// lowercase ASCII letters/digits (round-trips through `parse_keysym`),
/// otherwise `0x…` hex.
fn keysym_label(keysym: u32) -> String {
    if let Some(name) = keysyms::name_of(keysym) {
        return name.to_string();
    }
    if let Some(c) = char::from_u32(keysym) {
        if keysym <= 0x7e && (c.is_ascii_lowercase() || c.is_ascii_digit()) {
            return c.to_string();
        }
    }
    format!("0x{keysym:x}")
}

/// Effective physical → keysym assignment for one configuration: the preset
/// table (unshifted level), the `apple_jp` Command override, then user
/// remaps on top. Invalid remap entries are skipped exactly like
/// `Keymap::new` does (with a warning there). Output is sorted by physical
/// key name; ready for the editor's 割当表 view and unit tests.
pub fn effective_table(
    preset: Preset,
    command_as: CommandAs,
    remaps: &[(String, String)],
) -> Vec<(String, String)> {
    let mut map: HashMap<KeyCode, u32> = presets::lookup(preset)
        .into_iter()
        .map(|(code, entry)| (code, entry.base))
        .collect();
    // Apple presets: Command → Super or Ctrl, selectable (mirrors `map_keysym`).
    if preset.is_apple() && command_as == CommandAs::Ctrl {
        map.insert(KeyCode::SuperLeft, keysyms::CONTROL_L);
        map.insert(KeyCode::SuperRight, keysyms::CONTROL_R);
    }
    // User remaps win over the preset table (PLAN §B.5).
    let mut shifted_map: HashMap<KeyCode, u32> = HashMap::new();
    for (key_name, val) in remaps {
        if let (Some(code), Some((base, shifted))) =
            (code_from_name(key_name), parse_remap_value(val))
        {
            map.insert(code, base);
            match shifted {
                Some(s) => {
                    shifted_map.insert(code, s);
                }
                None => {
                    shifted_map.remove(&code);
                }
            }
        }
    }
    let mut out: Vec<(String, String)> = map
        .into_iter()
        .map(|(code, keysym)| {
            let label = match shifted_map.get(&code) {
                Some(s) => format!("{} (Shift: {})", keysym_label(keysym), keysym_label(*s)),
                None => keysym_label(keysym),
            };
            (key_code_name(code), label)
        })
        .collect();
    out.sort();
    out
}

/// Friendly Japanese label for a physical key, for GUI buttons
/// (e.g. `KeyA` → `"A"`, `NonConvert` → `"無変換"`, `SuperLeft` →
/// `"⌘ 左 (Win)"`). Falls back to the Debug name.
pub fn physical_key_label(code: KeyCode) -> String {
    use KeyCode::*;
    match code {
        KeyA => "A".into(),
        KeyB => "B".into(),
        KeyC => "C".into(),
        KeyD => "D".into(),
        KeyE => "E".into(),
        KeyF => "F".into(),
        KeyG => "G".into(),
        KeyH => "H".into(),
        KeyI => "I".into(),
        KeyJ => "J".into(),
        KeyK => "K".into(),
        KeyL => "L".into(),
        KeyM => "M".into(),
        KeyN => "N".into(),
        KeyO => "O".into(),
        KeyP => "P".into(),
        KeyQ => "Q".into(),
        KeyR => "R".into(),
        KeyS => "S".into(),
        KeyT => "T".into(),
        KeyU => "U".into(),
        KeyV => "V".into(),
        KeyW => "W".into(),
        KeyX => "X".into(),
        KeyY => "Y".into(),
        KeyZ => "Z".into(),
        Digit0 => "0".into(),
        Digit1 => "1".into(),
        Digit2 => "2".into(),
        Digit3 => "3".into(),
        Digit4 => "4".into(),
        Digit5 => "5".into(),
        Digit6 => "6".into(),
        Digit7 => "7".into(),
        Digit8 => "8".into(),
        Digit9 => "9".into(),
        Backquote => "`".into(),
        Minus => "-".into(),
        Equal => "=".into(),
        BracketLeft => "[".into(),
        BracketRight => "]".into(),
        Backslash => "\\".into(),
        Semicolon => ";".into(),
        Quote => "'".into(),
        Comma => ",".into(),
        Period => ".".into(),
        Slash => "/".into(),
        Escape => "Esc".into(),
        Tab => "Tab".into(),
        Backspace => "⌫ Backspace".into(),
        Enter => "Enter ⏎".into(),
        Space => "Space".into(),
        CapsLock => "Caps Lock".into(),
        NumLock => "Num Lock".into(),
        ScrollLock => "Scr Lk".into(),
        PrintScreen => "Print".into(),
        Pause => "Pause".into(),
        Insert => "Insert".into(),
        Delete => "Delete".into(),
        Home => "Home".into(),
        End => "End".into(),
        PageUp => "PgUp".into(),
        PageDown => "PgDn".into(),
        ArrowLeft => "←".into(),
        ArrowUp => "↑".into(),
        ArrowRight => "→".into(),
        ArrowDown => "↓".into(),
        ContextMenu => "Menu".into(),
        ShiftLeft => "Shift (左)".into(),
        ShiftRight => "Shift (右)".into(),
        ControlLeft => "Ctrl (左)".into(),
        ControlRight => "Ctrl (右)".into(),
        AltLeft => "Alt/⌥ (左)".into(),
        AltRight => "Alt/⌥ (右)".into(),
        SuperLeft => "⌘/Win (左)".into(),
        SuperRight => "⌘/Win (右)".into(),
        Meta => "Meta".into(),
        Hyper => "Hyper".into(),
        Convert => "変換".into(),
        NonConvert => "無変換".into(),
        KanaMode => "かな".into(),
        Lang1 => "Lang1".into(),
        Lang2 => "Lang2".into(),
        Lang3 => "かな (Lang3)".into(),
        Lang4 => "英数 (Lang4)".into(),
        Lang5 => "半角/全角".into(),
        IntlYen => "¥".into(),
        IntlRo => "ろ (IntlRo)".into(),
        IntlBackslash => "\\| (Intl)".into(),
        Fn => "Fn".into(),
        F1 => "F1".into(),
        F2 => "F2".into(),
        F3 => "F3".into(),
        F4 => "F4".into(),
        F5 => "F5".into(),
        F6 => "F6".into(),
        F7 => "F7".into(),
        F8 => "F8".into(),
        F9 => "F9".into(),
        F10 => "F10".into(),
        F11 => "F11".into(),
        F12 => "F12".into(),
        F13 => "F13".into(),
        F14 => "F14".into(),
        F15 => "F15".into(),
        F16 => "F16".into(),
        F17 => "F17".into(),
        F18 => "F18".into(),
        F19 => "F19".into(),
        F20 => "F20".into(),
        F21 => "F21".into(),
        F22 => "F22".into(),
        F23 => "F23".into(),
        F24 => "F24".into(),
        Numpad0 => "テンキー0".into(),
        Numpad1 => "テンキー1".into(),
        Numpad2 => "テンキー2".into(),
        Numpad3 => "テンキー3".into(),
        Numpad4 => "テンキー4".into(),
        Numpad5 => "テンキー5".into(),
        Numpad6 => "テンキー6".into(),
        Numpad7 => "テンキー7".into(),
        Numpad8 => "テンキー8".into(),
        Numpad9 => "テンキー9".into(),
        NumpadDecimal => "テンキー.".into(),
        NumpadAdd => "テンキー+".into(),
        NumpadSubtract => "テンキー-".into(),
        NumpadMultiply => "テンキー*".into(),
        NumpadDivide => "テンキー/".into(),
        NumpadEnter => "テンキーEnter".into(),
        NumpadEqual => "テンキー=".into(),
        _ => key_code_name(code),
    }
}

/// Set (or replace) the remap for one physical key in a profile's remap list.
/// Physical names are matched case-insensitively; an existing row for the
/// same physical key is overwritten instead of duplicated.
pub fn apply_remap(remaps: &mut Vec<(String, String)>, physical: &str, target: &str) {
    let want = physical.trim().to_ascii_lowercase();
    if let Some(row) = remaps
        .iter_mut()
        .find(|(k, _)| k.trim().to_ascii_lowercase() == want)
    {
        row.0 = physical.to_string();
        row.1 = target.to_string();
    } else {
        remaps.push((physical.to_string(), target.to_string()));
    }
}

/// Set only the Shift level of a physical key's remap, keeping its base:
/// an existing row keeps its current base target; a new row uses the
/// preset's base keysym for that key (falling back to the shifted target
/// itself when the preset has no entry for the key).
pub fn apply_shifted_remap(
    remaps: &mut Vec<(String, String)>,
    preset: Preset,
    physical: &str,
    shifted_target: &str,
) {
    let want = physical.trim().to_ascii_lowercase();
    let base = match remaps
        .iter()
        .find(|(k, _)| k.trim().to_ascii_lowercase() == want)
    {
        Some((_, v)) => v.split('|').next().unwrap_or("").trim().to_string(),
        None => {
            let table = presets::lookup(preset);
            match code_from_name(physical).and_then(|c| table.get(&c)) {
                Some(entry) => keysym_label(entry.base),
                None => shifted_target.to_string(),
            }
        }
    };
    let value = format!("{base}|{shifted_target}");
    apply_remap(remaps, physical, &value);
}

/// Remove the remap for one physical key (case-insensitive). Returns true
/// when a row was removed.
pub fn remove_remap(remaps: &mut Vec<(String, String)>, physical: &str) -> bool {
    let want = physical.trim().to_ascii_lowercase();
    let before = remaps.len();
    remaps.retain(|(k, _)| k.trim().to_ascii_lowercase() != want);
    remaps.len() != before
}

/// One-tap remap templates shown as GUI buttons: (button label, pairs of
/// physical key name → keysym name). Applying a template upserts each pair
/// via [`apply_remap`], so it never creates duplicate physical rows.
pub fn remap_templates() -> &'static [(&'static str, &'static [(&'static str, &'static str)])] {
    &[
        ("Caps Lock → Ctrl (左)", &[("CapsLock", "ctrl_l")]),
        ("Caps Lock → Esc", &[("CapsLock", "escape")]),
        ("無変換 → Alt (左)", &[("NonConvert", "alt_l")]),
        ("変換 → Alt (右)", &[("Convert", "alt_r")]),
        (
            "左Alt と 左Ctrl を入れ替え",
            &[("AltLeft", "ctrl_l"), ("ControlLeft", "alt_l")],
        ),
        (
            "左Win/⌘ と 左Alt を入れ替え",
            &[("SuperLeft", "alt_l"), ("AltLeft", "super_l")],
        ),
        (
            "かな → Ctrl (左) / 英数 → Alt (左)",
            &[("Lang3", "ctrl_l"), ("Lang4", "alt_l")],
        ),
    ]
}

/// Apply one template (by index into [`remap_templates`]) to a remap list.
/// Out-of-range indices are ignored.
pub fn apply_template(remaps: &mut Vec<(String, String)>, template_index: usize) {
    if let Some((_, pairs)) = remap_templates().get(template_index) {
        for (phys, target) in *pairs {
            apply_remap(remaps, phys, target);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(preset: Preset) -> KeymapConfig {
        KeymapConfig {
            preset,
            ..Default::default()
        }
    }

    const NO_MODS: ModifiersState = ModifiersState::empty();
    const SHIFT: ModifiersState = ModifiersState::SHIFT;

    #[test]
    fn letters_follow_preset_position_not_local_layout() {
        let mut km = Keymap::new(&cfg(Preset::Us104));
        // Pressing the physical 'A' key always sends keysym 'a' (0x61).
        let ev = km.handle_key(KeyCode::KeyA, true, NO_MODS);
        assert_eq!(ev, vec![(0x61, true)]);
        assert!(km.is_pressed(KeyCode::KeyA));
        let ev = km.handle_key(KeyCode::KeyA, false, NO_MODS);
        assert_eq!(ev, vec![(0x61, false)]);
        assert_eq!(km.pressed_count(), 0);
    }

    #[test]
    fn shifted_symbols_follow_preset() {
        let mut km = Keymap::new(&cfg(Preset::Us104));
        assert_eq!(
            km.handle_key(KeyCode::Digit2, true, SHIFT),
            vec![(0x40, true)]
        );
        let mut km = Keymap::new(&cfg(Preset::Jp106));
        assert_eq!(
            km.handle_key(KeyCode::Digit2, true, SHIFT),
            vec![(0x22, true)]
        );
    }

    #[test]
    fn shift_letter_sends_uppercase_keysym() {
        // Regression: letters had no Shift level, so Shift+A arrived as
        // 'a' on keysym-driven servers (x11vnc -xkb, macOS Screen Sharing).
        for preset in [Preset::Us104, Preset::Jp106, Preset::AppleJp] {
            let mut km = Keymap::new(&cfg(preset));
            assert_eq!(
                km.handle_key(KeyCode::KeyA, true, SHIFT),
                vec![(0x41, true)],
                "{preset:?} Shift+A must send 'A'"
            );
            assert_eq!(
                km.handle_key(KeyCode::KeyZ, true, SHIFT),
                vec![(0x5a, true)],
                "{preset:?} Shift+Z must send 'Z'"
            );
        }
    }

    #[test]
    fn shift_letter_uses_tracked_shift_when_modifier_snapshot_lags() {
        // ModifiersChanged can arrive after the letter press on some
        // platforms; the physically-held Shift tracked by the keymap
        // must still produce uppercase.
        let mut km = Keymap::new(&cfg(Preset::Us104));
        km.handle_key(KeyCode::ShiftLeft, true, NO_MODS);
        assert_eq!(
            km.handle_key(KeyCode::KeyB, true, NO_MODS),
            vec![(0x42, true)],
            "held Shift (stale snapshot) must still uppercase"
        );
        // Release of B must use the uppercase keysym that was sent.
        assert_eq!(
            km.handle_key(KeyCode::KeyB, false, NO_MODS),
            vec![(0x42, false)]
        );
    }

    #[test]
    fn capslock_uppercases_letters_only() {
        let mut km = Keymap::new(&cfg(Preset::Us104));
        km.handle_key(KeyCode::CapsLock, true, NO_MODS);
        km.handle_key(KeyCode::CapsLock, false, NO_MODS);
        assert_eq!(
            km.handle_key(KeyCode::KeyA, true, NO_MODS),
            vec![(0x41, true)]
        );
        // Symbols are unaffected by CapsLock.
        assert_eq!(
            km.handle_key(KeyCode::Digit2, true, NO_MODS),
            vec![(0x32, true)]
        );
        km.handle_key(KeyCode::KeyA, false, NO_MODS);
        km.handle_key(KeyCode::Digit2, false, NO_MODS);
        // Toggling CapsLock off restores lowercase.
        km.handle_key(KeyCode::CapsLock, true, NO_MODS);
        km.handle_key(KeyCode::CapsLock, false, NO_MODS);
        assert_eq!(
            km.handle_key(KeyCode::KeyA, true, NO_MODS),
            vec![(0x61, true)]
        );
    }

    #[test]
    fn release_uses_sent_keysym_even_if_preset_changed() {
        let mut km = Keymap::new(&cfg(Preset::Jp106));
        km.handle_key(KeyCode::BracketLeft, true, NO_MODS); // sent 0x40 '@'
        km.reconfigure(&cfg(Preset::Us104)); // now BracketLeft maps to 0x5b
        let ev = km.handle_key(KeyCode::BracketLeft, false, NO_MODS);
        assert_eq!(
            ev,
            vec![(0x40, false)],
            "must release the keysym that was sent"
        );
    }

    #[test]
    fn release_all_clears_pressed_set() {
        let mut km = Keymap::new(&cfg(Preset::Us104));
        km.handle_key(KeyCode::ShiftLeft, true, NO_MODS);
        km.handle_key(KeyCode::ControlLeft, true, NO_MODS);
        km.handle_key(KeyCode::KeyC, true, NO_MODS);
        assert_eq!(km.pressed_count(), 3);
        let mut ev = km.release_all();
        ev.sort();
        // KeyC was pressed while ShiftLeft was held, so it sent the
        // uppercase keysym 'C' (0x43) — releases must use what was sent.
        assert_eq!(ev, vec![(0x43, false), (0xffe1, false), (0xffe3, false)]);
        assert_eq!(km.pressed_count(), 0);
        // Second release-all sends nothing (no stuck keys).
        assert!(km.release_all().is_empty());
    }

    #[test]
    fn duplicate_press_ignored() {
        let mut km = Keymap::new(&cfg(Preset::Us104));
        assert!(!km.handle_key(KeyCode::KeyX, true, NO_MODS).is_empty());
        assert!(km.handle_key(KeyCode::KeyX, true, NO_MODS).is_empty());
        km.handle_key(KeyCode::KeyX, false, NO_MODS);
        assert!(km.handle_key(KeyCode::KeyX, false, NO_MODS).is_empty());
    }

    #[test]
    fn unknown_press_then_release_is_noop() {
        let mut km = Keymap::new(&cfg(Preset::Us104));
        assert!(km.handle_key(KeyCode::KeyQ, false, NO_MODS).is_empty());
    }

    #[test]
    fn user_remap_names_and_hex() {
        let cfg = KeymapConfig {
            preset: Preset::Us104,
            remaps: vec![
                ("KeyA".to_string(), "ctrl_l".to_string()),
                ("F13".to_string(), "0x1008FF13".to_string()),
                ("KeyB".to_string(), "kp_enter".to_string()),
            ],
            ..Default::default()
        };
        let mut km = Keymap::new(&cfg);
        assert_eq!(
            km.handle_key(KeyCode::KeyA, true, NO_MODS),
            vec![(0xffe3, true)]
        );
        assert_eq!(
            km.handle_key(KeyCode::F13, true, NO_MODS),
            vec![(0x1008ff13, true)]
        );
        assert_eq!(
            km.handle_key(KeyCode::KeyB, true, NO_MODS),
            vec![(0xff8d, true)]
        );
    }

    #[test]
    fn unknown_remap_names_warn_but_do_not_crash() {
        let cfg = KeymapConfig {
            preset: Preset::Us104,
            remaps: vec![
                ("NoSuchKey".to_string(), "ctrl_l".to_string()),
                ("KeyA".to_string(), "not_a_keysym".to_string()),
            ],
            ..Default::default()
        };
        let km = Keymap::new(&cfg);
        assert_eq!(km.warnings.len(), 2, "warnings: {:?}", km.warnings);
        // KeyA still maps normally.
        let mut km2 = Keymap::new(&cfg);
        assert_eq!(
            km2.handle_key(KeyCode::KeyA, true, NO_MODS),
            vec![(0x61, true)]
        );
    }

    #[test]
    fn apple_jp_command_as_super_or_ctrl() {
        let mut km = Keymap::new(&cfg(Preset::AppleJp));
        assert_eq!(
            km.handle_key(KeyCode::SuperLeft, true, NO_MODS),
            vec![(0xffeb, true)]
        );
        let cfg = KeymapConfig {
            preset: Preset::AppleJp,
            command_as: CommandAs::Ctrl,
            ..Default::default()
        };
        let mut km = Keymap::new(&cfg);
        assert_eq!(
            km.handle_key(KeyCode::SuperLeft, true, NO_MODS),
            vec![(0xffe3, true)]
        );
        assert_eq!(
            km.handle_key(KeyCode::SuperRight, true, NO_MODS),
            vec![(0xffe4, true)]
        );
        // Option (physical Alt) stays Alt in both modes.
        assert_eq!(
            km.handle_key(KeyCode::AltLeft, true, NO_MODS),
            vec![(0xffe9, true)]
        );
    }

    #[test]
    fn text_events_become_unicode_keysyms_and_dedup_physical() {
        let mut km = Keymap::new(&cfg(Preset::Us104));
        // Physical 'a' press...
        assert_eq!(
            km.handle_key(KeyCode::KeyA, true, NO_MODS),
            vec![(0x61, true)]
        );
        // ...followed by the text event for 'a' → suppressed.
        assert!(km.handle_text("a").is_empty());
        // IME text unrelated to the physical key → unicode keysyms down+up.
        assert_eq!(km.handle_text("日"), vec![(0x65e5, true), (0x65e5, false)]);
        km.end_frame();
        // The first echo consumed the one-shot suppression for this press.
        // (A text event that has not arrived *yet* at the frame boundary is
        // covered by `suppression_survives_until_release_not_frame_end`.)
        // After release, a fresh text event genuinely goes through.
        km.handle_key(KeyCode::KeyA, false, NO_MODS);
        assert_eq!(km.handle_text("a"), vec![(0x61, true), (0x61, false)]);
    }

    #[test]
    fn caps_lock_echo_matches_case_insensitively() {
        // Physical keysym is lowercase 'a'; with CapsLock the local text
        // event carries 'A'. It is still the same press → suppress.
        let mut km = Keymap::new(&cfg(Preset::Us104));
        assert_eq!(
            km.handle_key(KeyCode::KeyA, true, NO_MODS),
            vec![(0x61, true)]
        );
        assert!(km.handle_text("A").is_empty());
        // A genuinely different character still passes through.
        assert_eq!(km.handle_text("b"), vec![(0x62, true), (0x62, false)]);
    }

    #[test]
    fn suppression_survives_until_release_not_frame_end() {
        let mut km = Keymap::new(&cfg(Preset::Us104));
        km.handle_key(KeyCode::KeyA, true, NO_MODS);
        km.end_frame();
        km.end_frame();
        assert!(
            km.handle_text("a").is_empty(),
            "echo arriving frames later must be suppressed"
        );
        km.handle_key(KeyCode::KeyA, false, NO_MODS);
        km.end_frame();
        assert_eq!(km.handle_text("a"), vec![(0x61, true), (0x61, false)]);
    }

    #[test]
    fn shifted_symbol_echo_suppressed() {
        let mut km = Keymap::new(&cfg(Preset::Us104));
        assert_eq!(
            km.handle_key(KeyCode::Digit2, true, SHIFT),
            vec![(0x40, true)]
        );
        assert!(km.handle_text("@").is_empty());
    }

    #[test]
    fn text_toggle_off_disables_text_events() {
        let cfg = KeymapConfig {
            send_text_as_unicode: false,
            ..cfg(Preset::Us104)
        };
        let mut km = Keymap::new(&cfg);
        assert!(km.handle_text("あ").is_empty());
    }

    #[test]
    fn key_a_style_remap_key_names_parse() {
        for (name, code) in [
            ("KeyA", KeyCode::KeyA),
            ("keyZ", KeyCode::KeyZ),
            ("Digit3", KeyCode::Digit3),
            ("F13", KeyCode::F13),
            ("NonConvert", KeyCode::NonConvert),
            ("IntlYen", KeyCode::IntlYen),
            ("NumpadEnter", KeyCode::NumpadEnter),
            ("ShiftLeft", KeyCode::ShiftLeft),
        ] {
            assert_eq!(code_from_name(name), Some(code), "{name}");
        }
        assert_eq!(code_from_name("NotAKey"), None);
    }

    #[test]
    fn parse_keysym_forms() {
        assert_eq!(parse_keysym("0x1008FF13"), Some(0x1008ff13));
        assert_eq!(parse_keysym("65633"), Some(65633));
        assert_eq!(
            parse_keysym("2"),
            Some(0x32),
            "single digit is the character keysym"
        );
        assert_eq!(parse_keysym("ctrl_l"), Some(0xffe3));
        assert_eq!(parse_keysym("a"), Some(0x61));
        assert_eq!(parse_keysym("bogus"), None);
    }

    // -------------------------------------------------------------------
    // Classic remaps (press/release sequences through the pressed set)
    // -------------------------------------------------------------------

    #[test]
    fn remap_caps_lock_to_ctrl_l_press_release() {
        let cfg = KeymapConfig {
            preset: Preset::Us104,
            remaps: vec![("CapsLock".to_string(), "ctrl_l".to_string())],
            ..Default::default()
        };
        let mut km = Keymap::new(&cfg);
        assert_eq!(
            km.handle_key(KeyCode::CapsLock, true, NO_MODS),
            vec![(0xffe3, true)]
        );
        assert!(km.is_pressed(KeyCode::CapsLock));
        assert_eq!(
            km.handle_key(KeyCode::CapsLock, false, NO_MODS),
            vec![(0xffe3, false)]
        );
        assert_eq!(km.pressed_count(), 0);
    }

    #[test]
    fn remap_lalt_lctrl_swap_apple_jp_command_ctrl() {
        // Classic mac-style swap on apple_jp: Command → Ctrl (preset option)
        // and Alt ↔ Ctrl via remaps.
        let cfg = KeymapConfig {
            preset: Preset::AppleJp,
            command_as: CommandAs::Ctrl,
            remaps: vec![
                ("AltLeft".to_string(), "control_l".to_string()),
                ("ControlLeft".to_string(), "alt_l".to_string()),
            ],
            ..Default::default()
        };
        let mut km = Keymap::new(&cfg);
        // Physical Option (AltLeft) → Control_L (remap beats preset Alt).
        assert_eq!(
            km.handle_key(KeyCode::AltLeft, true, NO_MODS),
            vec![(0xffe3, true)]
        );
        assert_eq!(
            km.handle_key(KeyCode::AltLeft, false, NO_MODS),
            vec![(0xffe3, false)]
        );
        // Physical Ctrl → Alt_L.
        assert_eq!(
            km.handle_key(KeyCode::ControlLeft, true, NO_MODS),
            vec![(0xffe9, true)]
        );
        assert_eq!(
            km.handle_key(KeyCode::ControlLeft, false, NO_MODS),
            vec![(0xffe9, false)]
        );
        // Physical Command → Control_L/R (command_as = ctrl).
        assert_eq!(
            km.handle_key(KeyCode::SuperLeft, true, NO_MODS),
            vec![(0xffe3, true)]
        );
        assert_eq!(
            km.handle_key(KeyCode::SuperRight, true, NO_MODS),
            vec![(0xffe4, true)]
        );
        // Both Command keys still held → release_all undoes exactly the
        // sent keysyms (Control_L + Control_R, not Super).
        let mut ev = km.release_all();
        ev.sort();
        assert_eq!(
            ev,
            vec![(0xffe3, false), (0xffe4, false)],
            "Command L/R still held: Control_L + Control_R release"
        );
    }

    #[test]
    fn remap_muhenkan_to_alt_l_press_release() {
        let cfg = KeymapConfig {
            preset: Preset::Jp106,
            remaps: vec![("NonConvert".to_string(), "alt_l".to_string())],
            ..Default::default()
        };
        let mut km = Keymap::new(&cfg);
        assert_eq!(
            km.handle_key(KeyCode::NonConvert, true, NO_MODS),
            vec![(0xffe9, true)]
        );
        assert!(km.is_pressed(KeyCode::NonConvert));
        // 無変換 held as Alt: remote modifier state matches what was sent.
        assert_eq!(
            km.handle_key(KeyCode::NonConvert, false, NO_MODS),
            vec![(0xffe9, false)]
        );
        assert_eq!(km.pressed_count(), 0);
    }

    #[test]
    fn release_after_remap_change_uses_sent_keysym() {
        // Press with the remap active, then reconfigure WITHOUT it: the
        // release must undo the keysym that was actually sent (pressed-set
        // stores the sent keysym), not the new preset mapping (Caps_Lock).
        let with_remap = KeymapConfig {
            preset: Preset::Us104,
            remaps: vec![("CapsLock".to_string(), "ctrl_l".to_string())],
            ..Default::default()
        };
        let without = KeymapConfig {
            preset: Preset::Us104,
            ..Default::default()
        };
        let mut km = Keymap::new(&with_remap);
        assert_eq!(
            km.handle_key(KeyCode::CapsLock, true, NO_MODS),
            vec![(0xffe3, true)]
        );
        km.reconfigure(&without);
        assert_eq!(
            km.handle_key(KeyCode::CapsLock, false, NO_MODS),
            vec![(0xffe3, false)],
            "must release Control_L (sent), not Caps_Lock (current mapping)"
        );
        assert_eq!(km.pressed_count(), 0);
    }

    #[test]
    fn modifier_remap_works_through_pressed_set() {
        // Remap a modifier physical key to another modifier keysym and hold
        // it while typing: press/release pairs and release_all must all use
        // the remapped keysym.
        let cfg = KeymapConfig {
            preset: Preset::Us104,
            remaps: vec![
                ("ShiftLeft".to_string(), "control_l".to_string()),
                ("KeyQ".to_string(), "muhenkan".to_string()),
            ],
            ..Default::default()
        };
        let ctrl = ModifiersState::CONTROL;
        let mut km = Keymap::new(&cfg);
        assert_eq!(
            km.handle_key(KeyCode::ShiftLeft, true, NO_MODS),
            vec![(0xffe3, true)]
        );
        // A letter while the remapped modifier is held.
        assert_eq!(km.handle_key(KeyCode::KeyC, true, ctrl), vec![(0x63, true)]);
        assert_eq!(
            km.handle_key(KeyCode::KeyC, false, ctrl),
            vec![(0x63, false)]
        );
        // Duplicate press of the remapped modifier is ignored (no stuck key).
        assert!(km.handle_key(KeyCode::ShiftLeft, true, NO_MODS).is_empty());
        assert_eq!(
            km.handle_key(KeyCode::ShiftLeft, false, NO_MODS),
            vec![(0xffe3, false)]
        );
        assert_eq!(km.pressed_count(), 0);
        // Non-modifier target through the same path.
        assert_eq!(
            km.handle_key(KeyCode::KeyQ, true, NO_MODS),
            vec![(0xff22, true)]
        );
        assert!(km.is_pressed(KeyCode::KeyQ));
        km.release_all();
        assert_eq!(km.pressed_count(), 0);
    }

    // -------------------------------------------------------------------
    // Effective mapping table (editor 割当表)
    // -------------------------------------------------------------------

    fn table_get<'a>(table: &'a [(String, String)], phys: &str) -> Option<&'a str> {
        table
            .iter()
            .find(|(p, _)| p == phys)
            .map(|(_, v)| v.as_str())
    }

    #[test]
    fn effective_table_lists_preset_base_keysyms() {
        let t = effective_table(Preset::Us104, CommandAs::default(), &[]);
        assert_eq!(
            t,
            {
                let mut v = t.clone();
                v.sort();
                v
            },
            "must be sorted by physical name"
        );
        assert_eq!(table_get(&t, "KeyA"), Some("a"));
        assert_eq!(table_get(&t, "CapsLock"), Some("caps_lock"));
        assert_eq!(table_get(&t, "Digit1"), Some("1"));
        assert_eq!(table_get(&t, "F1"), Some("f1"));
        assert_eq!(table_get(&t, "NumpadEnter"), Some("kp_enter"));
        assert_eq!(table_get(&t, "Delete"), Some("delete"));
        assert_eq!(table_get(&t, "ShiftLeft"), Some("shift_l"));
    }

    #[test]
    fn effective_table_applies_remaps_and_skips_invalid() {
        let remaps = vec![
            ("CapsLock".to_string(), "ctrl_l".to_string()),
            ("F13".to_string(), "0x1008FF13".to_string()),
            ("NoSuchKey".to_string(), "ctrl_l".to_string()),
            ("KeyA".to_string(), "not_a_keysym".to_string()),
        ];
        let t = effective_table(Preset::Us104, CommandAs::default(), &remaps);
        assert_eq!(
            table_get(&t, "CapsLock"),
            Some("control_l"),
            "remap overrides preset (canonical name from name_of)"
        );
        assert_eq!(
            table_get(&t, "F13"),
            Some("xf86audioraisevolume"),
            "hex value decoded to its canonical name"
        );
        assert!(
            table_get(&t, "NoSuchKey").is_none(),
            "unknown physical key skipped"
        );
        assert_eq!(
            table_get(&t, "KeyA"),
            Some("a"),
            "invalid keysym keeps preset value"
        );
    }

    #[test]
    fn effective_table_apple_jp_command_as_ctrl() {
        let t = effective_table(Preset::AppleJp, CommandAs::Ctrl, &[]);
        assert_eq!(table_get(&t, "SuperLeft"), Some("control_l"));
        assert_eq!(table_get(&t, "SuperRight"), Some("control_r"));
        let t2 = effective_table(Preset::AppleJp, CommandAs::Super, &[]);
        assert_eq!(table_get(&t2, "SuperLeft"), Some("super_l"));
        // Non-apple presets ignore command_as.
        let t3 = effective_table(Preset::Us104, CommandAs::Ctrl, &[]);
        assert_eq!(table_get(&t3, "SuperLeft"), Some("super_l"));
        // Apple US honors command_as too, and the runtime agrees.
        let t4 = effective_table(Preset::AppleUs, CommandAs::Ctrl, &[]);
        assert_eq!(table_get(&t4, "SuperLeft"), Some("control_l"));
        let mut km = Keymap::new(&KeymapConfig {
            preset: Preset::AppleUs,
            command_as: CommandAs::Ctrl,
            ..Default::default()
        });
        assert_eq!(
            km.handle_key(KeyCode::SuperLeft, true, NO_MODS),
            vec![(0xffe3, true)]
        );
        // Non-Apple runtime ignores command_as (matches the table).
        let mut km2 = Keymap::new(&KeymapConfig {
            preset: Preset::Us104,
            command_as: CommandAs::Ctrl,
            ..Default::default()
        });
        assert_eq!(
            km2.handle_key(KeyCode::SuperLeft, true, NO_MODS),
            vec![(0xffeb, true)]
        );
    }

    #[test]
    fn apply_remap_upserts_and_remove_works() {
        let mut remaps: Vec<(String, String)> = vec![("KeyA".into(), "ctrl_l".into())];
        apply_remap(&mut remaps, "keya", "alt_l");
        assert_eq!(remaps, vec![("keya".to_string(), "alt_l".to_string())]);
        apply_remap(&mut remaps, "CapsLock", "ctrl_l");
        assert_eq!(remaps.len(), 2);
        assert!(remove_remap(&mut remaps, "CAPSLOCK"));
        assert!(!remove_remap(&mut remaps, "CapsLock"));
        assert_eq!(remaps.len(), 1);
    }

    #[test]
    fn parse_remap_value_forms() {
        assert_eq!(parse_remap_value("ctrl_l"), Some((0xffe3, None)));
        assert_eq!(parse_remap_value("2|at"), Some((0x32, Some(0x40))));
        assert_eq!(parse_remap_value("a | A"), Some((0x61, Some(0x41))));
        assert_eq!(parse_remap_value("a|"), Some((0x61, None)));
        assert_eq!(parse_remap_value("|at"), None, "empty base is invalid");
        assert_eq!(
            parse_remap_value("a|bogus"),
            None,
            "bad shifted invalidates the row"
        );
        assert_eq!(parse_remap_value("bogus"), None);
        assert_eq!(
            parse_remap_value("0x1008FF13|0x1008FF11"),
            Some((0x1008ff13, Some(0x1008ff11)))
        );
    }

    #[test]
    fn shifted_remap_sends_shift_level() {
        let cfg = KeymapConfig {
            preset: Preset::Us104,
            remaps: vec![("Digit2".to_string(), "2|at".to_string())],
            ..Default::default()
        };
        let mut km = Keymap::new(&cfg);
        assert!(km.warnings.is_empty(), "{:?}", km.warnings);
        assert_eq!(
            km.handle_key(KeyCode::Digit2, true, NO_MODS),
            vec![(0x32, true)]
        );
        km.handle_key(KeyCode::Digit2, false, NO_MODS);
        assert_eq!(
            km.handle_key(KeyCode::Digit2, true, SHIFT),
            vec![(0x40, true)]
        );
        assert_eq!(
            km.handle_key(KeyCode::Digit2, false, SHIFT),
            vec![(0x40, false)]
        );
        // Invalid shifted half: whole row ignored, preset mapping applies.
        let cfg = KeymapConfig {
            preset: Preset::Us104,
            remaps: vec![("Digit2".to_string(), "2|bogus".to_string())],
            ..Default::default()
        };
        let km = Keymap::new(&cfg);
        assert_eq!(km.warnings.len(), 1);
    }

    #[test]
    fn apply_shifted_remap_preserves_base_and_uses_preset_base() {
        // New row: base comes from the preset (US Digit2 base = '2').
        let mut remaps = Vec::new();
        apply_shifted_remap(&mut remaps, Preset::Us104, "Digit2", "at");
        assert_eq!(remaps, vec![("Digit2".to_string(), "2|at".to_string())]);
        // Existing row: its base is kept, only the shifted level changes.
        apply_remap(&mut remaps, "Digit2", "ctrl_l");
        apply_shifted_remap(&mut remaps, Preset::Us104, "Digit2", "alt_l");
        assert_eq!(
            remaps,
            vec![("Digit2".to_string(), "ctrl_l|alt_l".to_string())]
        );
        // Displayed in the effective table with the Shift level annotated.
        let t = effective_table(Preset::Us104, CommandAs::default(), &remaps);
        assert_eq!(table_get(&t, "Digit2"), Some("control_l (Shift: alt_l)"));
    }

    #[test]
    fn templates_apply_valid_pairs() {
        assert!(!remap_templates().is_empty());
        for (i, (label, pairs)) in remap_templates().iter().enumerate() {
            assert!(!label.is_empty() && !pairs.is_empty());
            let mut remaps = Vec::new();
            apply_template(&mut remaps, i);
            assert_eq!(remaps.len(), pairs.len(), "template {i}");
            for (phys, target) in *pairs {
                assert!(
                    code_from_name(phys).is_some(),
                    "template {i}: bad physical {phys}"
                );
                assert!(
                    parse_keysym(target).is_some(),
                    "template {i}: bad target {target}"
                );
            }
            // Re-applying must not duplicate rows.
            apply_template(&mut remaps, i);
            assert_eq!(remaps.len(), pairs.len(), "template {i} must upsert");
        }
        let mut remaps = Vec::new();
        apply_template(&mut remaps, 999);
        assert!(remaps.is_empty());
    }

    #[test]
    fn physical_key_labels_are_friendly() {
        assert_eq!(physical_key_label(KeyCode::KeyA), "A");
        assert_eq!(physical_key_label(KeyCode::Digit1), "1");
        assert_eq!(physical_key_label(KeyCode::NonConvert), "無変換");
        assert_eq!(physical_key_label(KeyCode::IntlYen), "¥");
        assert_eq!(physical_key_label(KeyCode::CapsLock), "Caps Lock");
        assert!(physical_key_label(KeyCode::SuperLeft).contains("⌘"));
    }

    // -------------------------------------------------------------------
    // Physical-key groups for the remap editor dropdown
    // -------------------------------------------------------------------

    #[test]
    fn physical_key_groups_roundtrip_and_coverage() {
        let groups = physical_key_groups();
        let mut seen = std::collections::HashSet::new();
        for (label, keys) in groups {
            assert!(!label.is_empty());
            for code in *keys {
                assert!(
                    seen.insert(*code),
                    "{code:?} appears in more than one group"
                );
                assert_eq!(
                    code_from_name(&key_code_name(*code)),
                    Some(*code),
                    "group entry must round-trip: {code:?}"
                );
            }
        }
        let all: Vec<KeyCode> = seen.into_iter().collect();
        // Coverage requirements: letters, digits, F1-F24, nav, numpad, media,
        // JIS (Intl* / Convert / NonConvert / KanaMode).
        for code in [
            KeyCode::KeyA,
            KeyCode::KeyZ,
            KeyCode::Digit0,
            KeyCode::Digit9,
            KeyCode::F1,
            KeyCode::F12,
            KeyCode::F24,
            KeyCode::Insert,
            KeyCode::ArrowUp,
            KeyCode::Numpad0,
            KeyCode::Numpad9,
            KeyCode::NumpadEnter,
            KeyCode::MediaPlayPause,
            KeyCode::AudioVolumeMute,
            KeyCode::IntlRo,
            KeyCode::IntlYen,
            KeyCode::IntlBackslash,
            KeyCode::Convert,
            KeyCode::NonConvert,
            KeyCode::KanaMode,
            KeyCode::CapsLock,
            KeyCode::ShiftLeft,
            KeyCode::SuperLeft,
            KeyCode::Backquote,
            KeyCode::Backslash,
        ] {
            assert!(all.contains(&code), "{code:?} missing from groups");
        }
    }

    #[test]
    fn key_code_name_matches_code_from_name() {
        for code in [
            KeyCode::KeyA,
            KeyCode::NonConvert,
            KeyCode::F13,
            KeyCode::NumpadDivide,
        ] {
            assert_eq!(code_from_name(&key_code_name(code)), Some(code));
        }
    }
}
