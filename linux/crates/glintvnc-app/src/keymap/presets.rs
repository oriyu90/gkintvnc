//! Physical-position → X11 keysym tables for each keyboard preset.
//!
//! Tables are built from the authoritative XKB layouts:
//! `xkeyboard-config symbols/{us,gb,jp}` (see `/usr/share/X11/xkb/symbols/`).
//! A physical key is identified by `winit::keyboard::KeyCode` (the W3C
//! `KeyboardEvent.code`), which corresponds to the printed *position* — so an
//! AZERTY/JIS keycap still maps to the right remote key.
//!
//! For each entry: `base` is the keysym sent with no modifiers, `shifted` is
//! sent when Shift is held (falls back to `base` if `None`).

use std::collections::HashMap;

use winit::keyboard::KeyCode;

use super::keysyms as ks;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum Preset {
    /// Standard 104/105-key US layout (also used for JIS-keyboard users whose
    /// remote is a US X server, matching what the remote expects).
    #[default]
    Us104,
    /// UK 105-key ISO layout (£, ¬, #~ on Backslash, \| on ISO extra key).
    Uk105,
    /// JIS 106-key layout: @, [, ], :, ^, ¥/ろ, 無変換/変換/ひらがなカタカナ, 半角/全角.
    Jp106,
    /// Apple JIS: Command as Super or Ctrl (switchable), Option=Alt_L, かな/英数,
    /// yen sign, F1-F12 sent as plain function keys.
    AppleJp,
    /// Apple US.
    AppleUs,
}

impl Preset {
    pub const ALL: [Preset; 5] = [
        Preset::Us104,
        Preset::Uk105,
        Preset::Jp106,
        Preset::AppleJp,
        Preset::AppleUs,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Preset::Us104 => "us104",
            Preset::Uk105 => "uk105",
            Preset::Jp106 => "jp106",
            Preset::AppleJp => "apple_jp",
            Preset::AppleUs => "apple_us",
        }
    }

    pub fn from_name(name: &str) -> Option<Preset> {
        Preset::ALL.into_iter().find(|p| p.name() == name)
    }

    /// Short Japanese label for GUI preset buttons.
    pub fn label(self) -> &'static str {
        match self {
            Preset::Us104 => "US 104キー",
            Preset::Uk105 => "UK 105キー",
            Preset::Jp106 => "日本語 106キー (JIS)",
            Preset::AppleJp => "Apple 日本語",
            Preset::AppleUs => "Apple US",
        }
    }

    /// One-line Japanese description shown under the preset buttons.
    pub fn description(self) -> &'static str {
        match self {
            Preset::Us104 => "英語配列。@ は Shift+2、¥キーは \\ として送ります。一般的なUSキーボード用。",
            Preset::Uk105 => "英国配列。Shift+2 は \"、Shift+3 は £、'@' は Shift+' の位置です。",
            Preset::Jp106 => "日本語106キー。@・[・]・:・^・¥(いろ)・無変換/変換/かな/英数・半角/全角に対応します。",
            Preset::AppleJp => "Apple JIS。そのまま ⌘=Super / ⌥=Option として送ります。下で ⌘ を Ctrl に変更できます。",
            Preset::AppleUs => "Apple US配列。左上の § キーに対応し、⌘ は Super として送ります。",
        }
    }

    /// Whether this is an Apple preset (Command key semantics apply).
    pub fn is_apple(self) -> bool {
        matches!(self, Preset::AppleJp | Preset::AppleUs)
    }
}

/// One physical key entry: base keysym + optional Shift-level keysym.
#[derive(Clone, Copy)]
pub struct Entry {
    pub code: KeyCode,
    pub base: u32,
    pub shifted: Option<u32>,
}

const fn e(code: KeyCode, base: u32) -> Entry {
    Entry {
        code,
        base,
        shifted: None,
    }
}

const fn es(code: KeyCode, base: u32, shifted: u32) -> Entry {
    Entry {
        code,
        base,
        shifted: Some(shifted),
    }
}

/// Keys shared by all presets (navigation, function keys, modifiers, numpad…).
pub const COMMON: &[Entry] = &[
    // Letters: base keysym is lowercase, the Shift level is the uppercase
    // keysym. The uppercase must be sent explicitly: some servers
    // (x11vnc -xkb, macOS Screen Sharing) derive the produced character
    // from the keysym alone and do NOT apply the separately-sent Shift
    // keysym to a lowercase letter keysym — Shift+A used to arrive as
    // 'a'. X11 servers accept the uppercase keysym equally well (it maps
    // to the same keycode at level 2).
    es(KeyCode::KeyA, 0x61, 0x41),
    es(KeyCode::KeyB, 0x62, 0x42),
    es(KeyCode::KeyC, 0x63, 0x43),
    es(KeyCode::KeyD, 0x64, 0x44),
    es(KeyCode::KeyE, 0x65, 0x45),
    es(KeyCode::KeyF, 0x66, 0x46),
    es(KeyCode::KeyG, 0x67, 0x47),
    es(KeyCode::KeyH, 0x68, 0x48),
    es(KeyCode::KeyI, 0x69, 0x49),
    es(KeyCode::KeyJ, 0x6a, 0x4a),
    es(KeyCode::KeyK, 0x6b, 0x4b),
    es(KeyCode::KeyL, 0x6c, 0x4c),
    es(KeyCode::KeyM, 0x6d, 0x4d),
    es(KeyCode::KeyN, 0x6e, 0x4e),
    es(KeyCode::KeyO, 0x6f, 0x4f),
    es(KeyCode::KeyP, 0x70, 0x50),
    es(KeyCode::KeyQ, 0x71, 0x51),
    es(KeyCode::KeyR, 0x72, 0x52),
    es(KeyCode::KeyS, 0x73, 0x53),
    es(KeyCode::KeyT, 0x74, 0x54),
    es(KeyCode::KeyU, 0x75, 0x55),
    es(KeyCode::KeyV, 0x76, 0x56),
    es(KeyCode::KeyW, 0x77, 0x57),
    es(KeyCode::KeyX, 0x78, 0x58),
    es(KeyCode::KeyY, 0x79, 0x59),
    es(KeyCode::KeyZ, 0x7a, 0x5a),
    e(KeyCode::Escape, ks::ESCAPE),
    e(KeyCode::Tab, ks::TAB),
    e(KeyCode::Backspace, ks::BACKSPACE),
    e(KeyCode::Enter, ks::RETURN),
    e(KeyCode::NumpadEnter, ks::KP_ENTER),
    e(KeyCode::Space, ks::SPACE),
    e(KeyCode::CapsLock, ks::CAPS_LOCK),
    e(KeyCode::NumLock, ks::NUM_LOCK),
    e(KeyCode::ScrollLock, ks::SCROLL_LOCK),
    e(KeyCode::PrintScreen, ks::PRINTSCREEN),
    e(KeyCode::Pause, ks::PAUSE),
    e(KeyCode::ContextMenu, ks::MENU),
    e(KeyCode::Insert, ks::INSERT),
    e(KeyCode::Delete, 0xffff),
    e(KeyCode::Home, ks::HOME),
    e(KeyCode::End, ks::END),
    e(KeyCode::PageUp, ks::PRIOR),
    e(KeyCode::PageDown, ks::NEXT),
    e(KeyCode::ArrowLeft, ks::LEFT),
    e(KeyCode::ArrowUp, ks::UP),
    e(KeyCode::ArrowRight, ks::RIGHT),
    e(KeyCode::ArrowDown, ks::DOWN),
    // Modifiers
    e(KeyCode::ShiftLeft, ks::SHIFT_L),
    e(KeyCode::ShiftRight, ks::SHIFT_R),
    e(KeyCode::ControlLeft, ks::CONTROL_L),
    e(KeyCode::ControlRight, ks::CONTROL_R),
    e(KeyCode::AltLeft, ks::ALT_L),
    e(KeyCode::AltRight, ks::ALT_R),
    e(KeyCode::SuperLeft, ks::SUPER_L),
    e(KeyCode::SuperRight, ks::SUPER_R),
    e(KeyCode::Meta, ks::META_L),
    e(KeyCode::Hyper, ks::HYPER_L),
    // Numpad
    e(KeyCode::Numpad0, ks::KP_0),
    e(KeyCode::Numpad1, ks::KP_0 + 1),
    e(KeyCode::Numpad2, ks::KP_0 + 2),
    e(KeyCode::Numpad3, ks::KP_0 + 3),
    e(KeyCode::Numpad4, ks::KP_0 + 4),
    e(KeyCode::Numpad5, ks::KP_0 + 5),
    e(KeyCode::Numpad6, ks::KP_0 + 6),
    e(KeyCode::Numpad7, ks::KP_0 + 7),
    e(KeyCode::Numpad8, ks::KP_0 + 8),
    e(KeyCode::Numpad9, ks::KP_0 + 9),
    e(KeyCode::NumpadDecimal, ks::KP_DECIMAL),
    e(KeyCode::NumpadAdd, ks::KP_ADD),
    e(KeyCode::NumpadSubtract, ks::KP_SUBTRACT),
    e(KeyCode::NumpadMultiply, ks::KP_MULTIPLY),
    e(KeyCode::NumpadDivide, ks::KP_DIVIDE),
    e(KeyCode::NumpadEqual, ks::KP_EQUAL),
    e(KeyCode::NumpadBackspace, ks::BACKSPACE),
    e(KeyCode::NumpadClear, 0xff0b), // Clear
    // Media / browser keys → XF86 keysyms
    e(KeyCode::MediaPlayPause, ks::XF86_AUDIO_PLAY),
    e(KeyCode::MediaStop, ks::XF86_AUDIO_STOP),
    e(KeyCode::MediaTrackNext, ks::XF86_AUDIO_NEXT),
    e(KeyCode::MediaTrackPrevious, ks::XF86_AUDIO_PREV),
    e(KeyCode::AudioVolumeUp, ks::XF86_AUDIO_RAISE_VOLUME),
    e(KeyCode::AudioVolumeDown, ks::XF86_AUDIO_LOWER_VOLUME),
    e(KeyCode::AudioVolumeMute, ks::XF86_AUDIO_MUTE),
    e(KeyCode::LaunchMail, ks::XF86_MAIL),
    e(KeyCode::LaunchApp1, ks::XF86_MY_COMPUTER),
    e(KeyCode::LaunchApp2, ks::XF86_CALCULATOR),
    e(KeyCode::BrowserBack, ks::XF86_BACK),
    e(KeyCode::BrowserForward, ks::XF86_FORWARD),
    e(KeyCode::BrowserRefresh, ks::XF86_REFRESH),
    e(KeyCode::BrowserStop, ks::XF86_STOP),
    e(KeyCode::BrowserSearch, ks::XF86_SEARCH),
    e(KeyCode::BrowserFavorites, ks::XF86_FAVORITES),
    e(KeyCode::BrowserHome, ks::XF86_HOME_PAGE),
    e(KeyCode::Eject, ks::XF86_EJECT),
    e(KeyCode::Power, ks::XF86_POWER_OFF),
    e(KeyCode::Sleep, ks::XF86_SLEEP),
    // Japanese keys present regardless of preset (harmless elsewhere)
    e(KeyCode::Convert, ks::HENKAN_MODE),
    e(KeyCode::NonConvert, ks::MUHENKAN),
    es(KeyCode::KanaMode, ks::HIRAGANA_KATAKANA, ks::ROMAJI), // ひらがな/カタカナ + ローマ字
    es(KeyCode::Lang3, ks::HIRAGANA_KATAKANA, ks::ROMAJI),    // evdev 90: かな (KEY_KATAKANA)
    e(KeyCode::Lang4, ks::EISU_TOGGLE),                       // evdev 91: 英数 (KEY_HIRAGANA)
    es(KeyCode::Lang5, ks::ZENKAKU_HANKAKU, ks::KANJI),       // evdev 85: 半角/全角
    // Function keys F1..F24 → 0xffbe..0xffd5
    e(KeyCode::F1, ks::F1),
    e(KeyCode::F2, ks::F1 + 1),
    e(KeyCode::F3, ks::F1 + 2),
    e(KeyCode::F4, ks::F1 + 3),
    e(KeyCode::F5, ks::F1 + 4),
    e(KeyCode::F6, ks::F1 + 5),
    e(KeyCode::F7, ks::F1 + 6),
    e(KeyCode::F8, ks::F1 + 7),
    e(KeyCode::F9, ks::F1 + 8),
    e(KeyCode::F10, ks::F1 + 9),
    e(KeyCode::F11, ks::F1 + 10),
    e(KeyCode::F12, ks::F1 + 11),
    e(KeyCode::F13, ks::F1 + 12),
    e(KeyCode::F14, ks::F1 + 13),
    e(KeyCode::F15, ks::F1 + 14),
    e(KeyCode::F16, ks::F1 + 15),
    e(KeyCode::F17, ks::F1 + 16),
    e(KeyCode::F18, ks::F1 + 17),
    e(KeyCode::F19, ks::F1 + 18),
    e(KeyCode::F20, ks::F1 + 19),
    e(KeyCode::F21, ks::F1 + 20),
    e(KeyCode::F22, ks::F1 + 21),
    e(KeyCode::F23, ks::F1 + 22),
    e(KeyCode::F24, ks::F24),
];

/// US 104/105 punctuation and digits (Level-2 shared with most presets).
pub const US_PUNCT: &[Entry] = &[
    es(KeyCode::Backquote, ks::GRAVE, ks::TILDE),
    es(KeyCode::Digit1, 0x31, ks::EXCLAM),
    es(KeyCode::Digit2, 0x32, ks::AT),
    es(KeyCode::Digit3, 0x33, ks::NUMBERSIGN),
    es(KeyCode::Digit4, 0x34, ks::DOLLAR),
    es(KeyCode::Digit5, 0x35, ks::PERCENT),
    es(KeyCode::Digit6, 0x36, ks::ASCIICIRCUM),
    es(KeyCode::Digit7, 0x37, ks::AMPERSAND),
    es(KeyCode::Digit8, 0x38, ks::ASTERISK),
    es(KeyCode::Digit9, 0x39, ks::PARENLEFT),
    es(KeyCode::Digit0, 0x30, ks::PARENRIGHT),
    es(KeyCode::Minus, ks::MINUS, ks::UNDERSCORE),
    es(KeyCode::Equal, ks::EQUALS, ks::PLUS),
    es(KeyCode::BracketLeft, ks::BRACKETLEFT, ks::BRACELEFT),
    es(KeyCode::BracketRight, ks::BRACKETRIGHT, ks::BRACERIGHT),
    es(KeyCode::Backslash, 0x5c, ks::BAR),
    es(KeyCode::Semicolon, ks::SEMICOLON, ks::COLON),
    es(KeyCode::Quote, ks::APOSTROPHE, ks::QUOTEDBL),
    es(KeyCode::Comma, ks::COMMA, ks::LESS),
    es(KeyCode::Period, ks::PERIOD, ks::GREATER),
    es(KeyCode::Slash, ks::SLASH, ks::QUESTION),
];

pub fn table(preset: Preset) -> Vec<Entry> {
    let mut v: Vec<Entry> = COMMON.to_vec();
    v.extend_from_slice(US_PUNCT);
    match preset {
        Preset::Us104 => {
            // ISO extra key on 105-key international boards: `<>|` variants keep US \|.
            v.push(es(KeyCode::IntlBackslash, 0x5c, ks::BAR));
        }
        Preset::Uk105 => {
            // xkeyboard-config symbols/gb "basic":
            // TLDE grave/notsign, AE02 ", AE03 £, AC11 '/@, BKSL #/~, LSGT \/|
            for (code, base, shifted) in [
                (KeyCode::Backquote, ks::GRAVE, 0xac), // ¬
                (KeyCode::Digit2, 0x32, ks::QUOTEDBL),
                (KeyCode::Digit3, 0x33, 0xa3),                   // £
                (KeyCode::Quote, ks::APOSTROPHE, ks::AT),        // '/@
                (KeyCode::Backslash, ks::NUMBERSIGN, ks::TILDE), // #/~
                (KeyCode::IntlBackslash, 0x5c, ks::BAR),         // ISO extra \| key
            ] {
                v.push(es(code, base, shifted));
            }
        }
        Preset::Jp106 => {
            // xkeyboard-config symbols/jp "common":
            for (code, base, shifted) in [
                (KeyCode::Backquote, ks::ZENKAKU_HANKAKU, ks::KANJI), // 半角/全角 → 漢字 (XKB jp <HZTG>)
                (KeyCode::CapsLock, ks::EISU_TOGGLE, ks::CAPS_LOCK), // 英数 / CapsLock (XKB jp <CAPS>)
                (KeyCode::Digit2, 0x32, ks::QUOTEDBL),               // 2 → "
                (KeyCode::Digit6, 0x36, ks::AMPERSAND),              // 6 → &
                (KeyCode::Digit7, 0x37, ks::APOSTROPHE),             // 7 → '
                (KeyCode::Digit8, 0x38, ks::PARENLEFT),              // 8 → (
                (KeyCode::Digit9, 0x39, ks::PARENRIGHT),             // 9 → )
                (KeyCode::Digit0, 0x30, ks::TILDE),                  // 0 → ~ (jp106 default)
                (KeyCode::Minus, ks::MINUS, ks::EQUALS),             // - → =
                (KeyCode::Equal, ks::ASCIICIRCUM, ks::TILDE),        // ^ → ~
                (KeyCode::BracketLeft, ks::AT, ks::GRAVE),           // @ → `
                (KeyCode::BracketRight, ks::BRACKETLEFT, ks::BRACELEFT), // [ → {
                (KeyCode::Backslash, ks::BRACKETRIGHT, ks::BRACERIGHT), // ] → }
                (KeyCode::Semicolon, ks::SEMICOLON, ks::PLUS),       // ; → +
                (KeyCode::Quote, ks::COLON, ks::ASTERISK),           // : → *
                (KeyCode::Comma, ks::COMMA, ks::LESS),
                (KeyCode::Period, ks::PERIOD, ks::GREATER),
                (KeyCode::Slash, ks::SLASH, ks::QUESTION),
                (KeyCode::IntlRo, 0x5c, ks::UNDERSCORE), // ろ key → \ / _
                (KeyCode::Lang5, ks::ZENKAKU_HANKAKU, ks::KANJI),
            ] {
                v.push(es(code, base, shifted));
            }
            // ¥ key (evdev 124 → winit IntlYen). Keycap is ¥; the XKB "jp106"
            // default maps this position to backslash/bar (OADG109A uses yen/bar).
            // We follow the keycap (remappable via TOML if the remote disagrees).
            v.push(es(KeyCode::IntlYen, 0xa5, ks::BAR));
        }
        Preset::AppleJp => {
            for (code, base, shifted) in [
                (KeyCode::Digit2, 0x32, ks::QUOTEDBL),
                (KeyCode::Digit6, 0x36, ks::AMPERSAND),
                (KeyCode::Digit7, 0x37, ks::APOSTROPHE),
                (KeyCode::Digit8, 0x38, ks::PARENLEFT),
                (KeyCode::Digit9, 0x39, ks::PARENRIGHT),
                (KeyCode::Minus, ks::MINUS, ks::EQUALS),
                (KeyCode::Equal, ks::ASCIICIRCUM, ks::TILDE),
                (KeyCode::BracketLeft, ks::AT, ks::GRAVE),
                (KeyCode::BracketRight, ks::BRACKETLEFT, ks::BRACELEFT),
                (KeyCode::Backslash, ks::BRACKETRIGHT, ks::BRACERIGHT),
                (KeyCode::Semicolon, ks::SEMICOLON, ks::PLUS),
                (KeyCode::Quote, ks::COLON, ks::ASTERISK),
                (KeyCode::IntlRo, 0x5c, ks::UNDERSCORE),
            ] {
                v.push(es(code, base, shifted));
            }
            v.push(es(KeyCode::IntlYen, 0xa5, ks::BAR));
        }
        Preset::AppleUs => {
            // Same printing as US ANSI/ISO; ISO § key sits on IntlBackslash.
            v.push(es(KeyCode::IntlBackslash, 0xa7, 0xb1)); // § / ±
        }
    }
    v
}

/// Build a lookup map: physical key → (base, shifted).
pub fn lookup(preset: Preset) -> HashMap<KeyCode, Entry> {
    table(preset).into_iter().map(|e| (e.code, e)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use winit::keyboard::KeyCode;

    fn base(p: Preset, code: KeyCode) -> u32 {
        lookup(p)[&code].base
    }
    fn shifted(p: Preset, code: KeyCode) -> u32 {
        lookup(p)[&code].shifted.unwrap()
    }

    #[test]
    fn preset_names_roundtrip() {
        for p in Preset::ALL {
            assert_eq!(Preset::from_name(p.name()), Some(p));
        }
        assert_eq!(Preset::from_name("nope"), None);
    }

    #[test]
    fn us104_main_keys() {
        assert_eq!(base(Preset::Us104, KeyCode::KeyA), 0x61);
        assert_eq!(base(Preset::Us104, KeyCode::KeyZ), 0x7a);
        assert_eq!(base(Preset::Us104, KeyCode::Digit0), 0x30);
        assert_eq!(shifted(Preset::Us104, KeyCode::Digit1), 0x21);
        assert_eq!(base(Preset::Us104, KeyCode::BracketLeft), 0x5b);
        assert_eq!(shifted(Preset::Us104, KeyCode::BracketLeft), 0x7b);
        assert_eq!(base(Preset::Us104, KeyCode::Quote), 0x27);
        assert_eq!(shifted(Preset::Us104, KeyCode::Quote), 0x22);
        assert_eq!(base(Preset::Us104, KeyCode::Backquote), 0x60);
        assert_eq!(shifted(Preset::Us104, KeyCode::Backquote), 0x7e);
        assert_eq!(base(Preset::Us104, KeyCode::Backslash), 0x5c);
    }

    #[test]
    fn uk105_main_keys() {
        assert_eq!(shifted(Preset::Uk105, KeyCode::Digit3), 0xa3); // £
        assert_eq!(shifted(Preset::Uk105, KeyCode::Backquote), 0xac); // ¬
        assert_eq!(shifted(Preset::Uk105, KeyCode::Quote), 0x40); // '/@
        assert_eq!(base(Preset::Uk105, KeyCode::Backslash), 0x23); // #/~
        assert_eq!(shifted(Preset::Uk105, KeyCode::Backslash), 0x7e);
        assert_eq!(base(Preset::Uk105, KeyCode::IntlBackslash), 0x5c); // ISO \|
        assert_eq!(shifted(Preset::Uk105, KeyCode::IntlBackslash), 0x7c);
        // UK shares US for most keys
        assert_eq!(base(Preset::Uk105, KeyCode::KeyL), 0x6c);
        assert_eq!(base(Preset::Uk105, KeyCode::BracketLeft), 0x5b);
    }

    #[test]
    fn jp106_main_keys() {
        // 円記号/かな/変換・無変換/ローマ字 + punctuation
        assert_eq!(base(Preset::Jp106, KeyCode::IntlYen), 0xa5); // ¥
        assert_eq!(shifted(Preset::Jp106, KeyCode::IntlYen), 0x7c); // |
        assert_eq!(base(Preset::Jp106, KeyCode::NonConvert), 0xff22); // 無変換
        assert_eq!(base(Preset::Jp106, KeyCode::Convert), 0xff23); // 変換
        assert_eq!(base(Preset::Jp106, KeyCode::KanaMode), 0xff27); // ひらがな/カタカナ
        assert_eq!(base(Preset::Jp106, KeyCode::Lang3), 0xff27);
        assert_eq!(shifted(Preset::Jp106, KeyCode::KanaMode), 0xff24); // ローマ字
        assert_eq!(base(Preset::Jp106, KeyCode::Backquote), 0xff2a); // 半角/全角
        assert_eq!(shifted(Preset::Jp106, KeyCode::Backquote), 0xff21); // Shift → 漢字
        assert_eq!(base(Preset::Jp106, KeyCode::CapsLock), 0xff30); // 英数 (Eisu_toggle)
        assert_eq!(shifted(Preset::Jp106, KeyCode::CapsLock), 0xffe5); // Shift → Caps_Lock
        assert_eq!(base(Preset::Jp106, KeyCode::BracketLeft), 0x40); // @
        assert_eq!(shifted(Preset::Jp106, KeyCode::BracketLeft), 0x60); // `
        assert_eq!(base(Preset::Jp106, KeyCode::BracketRight), 0x5b); // [
        assert_eq!(base(Preset::Jp106, KeyCode::Backslash), 0x5d); // ]
        assert_eq!(shifted(Preset::Jp106, KeyCode::Backslash), 0x7d); // }
        assert_eq!(base(Preset::Jp106, KeyCode::Quote), 0x3a); // :
        assert_eq!(shifted(Preset::Jp106, KeyCode::Quote), 0x2a); // *
        assert_eq!(base(Preset::Jp106, KeyCode::Semicolon), 0x3b);
        assert_eq!(shifted(Preset::Jp106, KeyCode::Semicolon), 0x2b); // +
        assert_eq!(base(Preset::Jp106, KeyCode::Equal), 0x5e); // ^
        assert_eq!(shifted(Preset::Jp106, KeyCode::Equal), 0x7e); // ~
        assert_eq!(shifted(Preset::Jp106, KeyCode::Digit2), 0x22); // "
        assert_eq!(shifted(Preset::Jp106, KeyCode::Digit7), 0x27); // '
        assert_eq!(shifted(Preset::Jp106, KeyCode::Digit6), 0x26); // &
        assert_eq!(shifted(Preset::Jp106, KeyCode::Minus), 0x3d); // =
        assert_eq!(base(Preset::Jp106, KeyCode::IntlRo), 0x5c); // ろ → \
        assert_eq!(shifted(Preset::Jp106, KeyCode::IntlRo), 0x5f); // _
    }

    #[test]
    fn apple_jp_main_keys() {
        assert_eq!(base(Preset::AppleJp, KeyCode::IntlYen), 0xa5);
        assert_eq!(base(Preset::AppleJp, KeyCode::BracketLeft), 0x40);
        assert_eq!(base(Preset::AppleJp, KeyCode::Quote), 0x3a);
        // かな / 英数 keys (evdev 90/91 → winit Lang3/Lang4)
        assert_eq!(base(Preset::AppleJp, KeyCode::Lang3), 0xff27); // かな side
        assert_eq!(base(Preset::AppleJp, KeyCode::Lang4), 0xff30); // 英数 side
                                                                   // F1..F12 stay plain function keys
        assert_eq!(base(Preset::AppleJp, KeyCode::F1), 0xffbe);
        assert_eq!(base(Preset::AppleJp, KeyCode::F12), 0xffc9);
        assert_eq!(base(Preset::AppleJp, KeyCode::F24), 0xffd5);
    }

    #[test]
    fn apple_us_main_keys() {
        assert_eq!(base(Preset::AppleUs, KeyCode::KeyA), 0x61);
        assert_eq!(base(Preset::AppleUs, KeyCode::BracketLeft), 0x5b);
        assert_eq!(base(Preset::AppleUs, KeyCode::IntlBackslash), 0xa7); // §
        assert_eq!(base(Preset::AppleUs, KeyCode::F5), 0xffc2);
    }

    #[test]
    fn nav_and_numpad_all_presets() {
        for p in Preset::ALL {
            assert_eq!(base(p, KeyCode::Delete), 0xffff);
            assert_eq!(base(p, KeyCode::Insert), 0xff63);
            assert_eq!(base(p, KeyCode::Home), 0xff50);
            assert_eq!(base(p, KeyCode::End), 0xff57);
            assert_eq!(base(p, KeyCode::PageUp), 0xff55);
            assert_eq!(base(p, KeyCode::PageDown), 0xff56);
            assert_eq!(base(p, KeyCode::ArrowUp), 0xff52);
            assert_eq!(base(p, KeyCode::ArrowLeft), 0xff51);
            assert_eq!(base(p, KeyCode::ArrowRight), 0xff53);
            assert_eq!(base(p, KeyCode::ArrowDown), 0xff54);
            assert_eq!(base(p, KeyCode::PrintScreen), 0xff61);
            assert_eq!(base(p, KeyCode::ScrollLock), 0xff14);
            assert_eq!(base(p, KeyCode::Pause), 0xff13);
            assert_eq!(base(p, KeyCode::NumLock), 0xff7f);
            assert_eq!(base(p, KeyCode::ContextMenu), 0xff67);
            for i in 0..10u32 {
                let code = match i {
                    0 => KeyCode::Numpad0,
                    1 => KeyCode::Numpad1,
                    2 => KeyCode::Numpad2,
                    3 => KeyCode::Numpad3,
                    4 => KeyCode::Numpad4,
                    5 => KeyCode::Numpad5,
                    6 => KeyCode::Numpad6,
                    7 => KeyCode::Numpad7,
                    8 => KeyCode::Numpad8,
                    _ => KeyCode::Numpad9,
                };
                assert_eq!(base(p, code), 0xffb0 + i);
            }
            assert_eq!(base(p, KeyCode::NumpadDecimal), 0xffae);
            assert_eq!(base(p, KeyCode::NumpadEnter), 0xff8d);
            assert_eq!(base(p, KeyCode::NumpadAdd), 0xffab);
            assert_eq!(base(p, KeyCode::NumpadSubtract), 0xffad);
            assert_eq!(base(p, KeyCode::NumpadMultiply), 0xffaa);
            assert_eq!(base(p, KeyCode::NumpadDivide), 0xffaf);
            // media
            assert_eq!(base(p, KeyCode::MediaPlayPause), 0x1008ff14);
            assert_eq!(base(p, KeyCode::MediaStop), 0x1008ff15);
            assert_eq!(base(p, KeyCode::MediaTrackNext), 0x1008ff17);
            assert_eq!(base(p, KeyCode::MediaTrackPrevious), 0x1008ff16);
            assert_eq!(base(p, KeyCode::AudioVolumeUp), 0x1008ff13);
            assert_eq!(base(p, KeyCode::AudioVolumeDown), 0x1008ff11);
            assert_eq!(base(p, KeyCode::AudioVolumeMute), 0x1008ff12);
            // modifiers
            assert_eq!(base(p, KeyCode::ShiftLeft), 0xffe1);
            assert_eq!(base(p, KeyCode::ShiftRight), 0xffe2);
            assert_eq!(base(p, KeyCode::ControlLeft), 0xffe3);
            assert_eq!(base(p, KeyCode::ControlRight), 0xffe4);
            assert_eq!(base(p, KeyCode::AltLeft), 0xffe9);
            assert_eq!(base(p, KeyCode::AltRight), 0xffea);
            assert_eq!(base(p, KeyCode::SuperLeft), 0xffeb);
            assert_eq!(base(p, KeyCode::SuperRight), 0xffec);
        }
    }
}
