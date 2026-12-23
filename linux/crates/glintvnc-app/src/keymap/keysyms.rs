//! X11 keysym constants and a decode table for user-supplied keysym names.
//!
//! Values follow `/usr/include/X11/keysymdef.h` and `XF86keysym.h`.

/// Convert a Latin-1 / ASCII character to its keysym (== Unicode code point).
#[allow(dead_code)] // public helper; exercised by unit tests
pub fn latin1(c: char) -> Option<u32> {
    let cp = c as u32;
    // Unicode Latin-1 supplement maps 1:1 to keysyms 0xa0..=0xff.
    // ASCII is identity.
    if cp == 0 || cp > 0xff {
        None
    } else {
        Some(cp)
    }
}

// ---------------------------------------------------------------------------
// Latin-1 symbols used by the preset tables
// ---------------------------------------------------------------------------
pub const SPACE: u32 = 0x20;
pub const EXCLAM: u32 = 0x21;
pub const QUOTEDBL: u32 = 0x22;
pub const NUMBERSIGN: u32 = 0x23;
pub const DOLLAR: u32 = 0x24;
pub const PERCENT: u32 = 0x25;
pub const AMPERSAND: u32 = 0x26;
pub const APOSTROPHE: u32 = 0x27;
pub const PARENLEFT: u32 = 0x28;
pub const PARENRIGHT: u32 = 0x29;
pub const ASTERISK: u32 = 0x2a;
pub const PLUS: u32 = 0x2b;
pub const COMMA: u32 = 0x2c;
pub const MINUS: u32 = 0x2d;
pub const PERIOD: u32 = 0x2e;
pub const SLASH: u32 = 0x2f;
pub const GRAVE: u32 = 0x60;
pub const LESS: u32 = 0x3c;
pub const GREATER: u32 = 0x3e;
pub const QUESTION: u32 = 0x3f;
pub const AT: u32 = 0x40;
pub const ASCIICIRCUM: u32 = 0x5e;
pub const UNDERSCORE: u32 = 0x5f;
pub const BRACKETLEFT: u32 = 0x5b;
pub const BRACKETRIGHT: u32 = 0x5d;
pub const BRACELEFT: u32 = 0x7b;
pub const BRACERIGHT: u32 = 0x7d;
pub const BAR: u32 = 0x7c;
pub const TILDE: u32 = 0x7e;
pub const COLON: u32 = 0x3a;
pub const SEMICOLON: u32 = 0x3b;
pub const EQUALS: u32 = 0x3d;

// ---------------------------------------------------------------------------
// Control / function keys (0xff00 block)
// ---------------------------------------------------------------------------
pub const BACKSPACE: u32 = 0xff08;
pub const TAB: u32 = 0xff09;
pub const RETURN: u32 = 0xff0d;
pub const ESCAPE: u32 = 0xff1b;
pub const SCROLL_LOCK: u32 = 0xff14;
pub const PAUSE: u32 = 0xff13;
pub const KANJI: u32 = 0xff21;
pub const MUHENKAN: u32 = 0xff22;
pub const HENKAN_MODE: u32 = 0xff23;
pub const ROMAJI: u32 = 0xff24;
pub const HIRAGANA: u32 = 0xff25;
pub const KATAKANA: u32 = 0xff26;
pub const HIRAGANA_KATAKANA: u32 = 0xff27;
pub const ZENKAKU_HANKAKU: u32 = 0xff2a;
pub const KANA_MODE: u32 = 0xff2e;
pub const EISU_TOGGLE: u32 = 0xff30;
pub const HOME: u32 = 0xff50;
pub const LEFT: u32 = 0xff51;
pub const UP: u32 = 0xff52;
pub const RIGHT: u32 = 0xff53;
pub const DOWN: u32 = 0xff54;
pub const PRIOR: u32 = 0xff55; // PageUp
pub const NEXT: u32 = 0xff56; // PageDown
pub const END: u32 = 0xff57;
pub const NUM_LOCK: u32 = 0xff7f;
pub const KP_SPACE: u32 = 0xff80;
pub const KP_TAB: u32 = 0xff89;
pub const KP_ENTER: u32 = 0xff8d;
pub const KP_F1: u32 = 0xff91;
pub const KP_F2: u32 = 0xff92;
pub const KP_F3: u32 = 0xff93;
pub const KP_F4: u32 = 0xff94;
pub const KP_HOME: u32 = 0xff95;
pub const KP_LEFT: u32 = 0xff96;
pub const KP_UP: u32 = 0xff97;
pub const KP_RIGHT: u32 = 0xff98;
// keysymdef.h: KP_Prior 0xff9a (Page_Up 0xff9a is a deprecated alias);
// 0xff99 is KP_Down.
pub const KP_PRIOR: u32 = 0xff9a;
pub const KP_PAGE_UP: u32 = 0xff9a;
pub const KP_NEXT: u32 = 0xff9b;
pub const KP_PAGE_DOWN: u32 = 0xff9b;
pub const KP_DOWN: u32 = 0xff99;
pub const KP_END: u32 = 0xff9c;
pub const KP_BEGIN: u32 = 0xff9d;
pub const KP_INSERT: u32 = 0xff9e;
pub const KP_DELETE: u32 = 0xff9f;
pub const KP_EQUAL: u32 = 0xffbd;
pub const KP_MULTIPLY: u32 = 0xffaa;
pub const KP_ADD: u32 = 0xffab;
pub const KP_SEPARATOR: u32 = 0xffac;
pub const KP_SUBTRACT: u32 = 0xffad;
pub const KP_DECIMAL: u32 = 0xffae;
pub const KP_DIVIDE: u32 = 0xffaf;
pub const KP_0: u32 = 0xffb0;
pub const KP_9: u32 = 0xffb9;
pub const F1: u32 = 0xffbe; // … F12 = 0xffc9, F13 = 0xffca … F24 = 0xffd5
#[allow(dead_code)]
pub const F24: u32 = 0xffd5;
pub const SHIFT_L: u32 = 0xffe1;
pub const SHIFT_R: u32 = 0xffe2;
pub const CONTROL_L: u32 = 0xffe3;
pub const CONTROL_R: u32 = 0xffe4;
pub const CAPS_LOCK: u32 = 0xffe5;
pub const SHIFT_LOCK: u32 = 0xffe6;
pub const META_L: u32 = 0xffe7;
pub const META_R: u32 = 0xffe8;
pub const ALT_L: u32 = 0xffe9;
pub const ALT_R: u32 = 0xffea;
pub const SUPER_L: u32 = 0xffeb;
pub const SUPER_R: u32 = 0xffec;
pub const HYPER_L: u32 = 0xffed;
pub const HYPER_R: u32 = 0xffee;
pub const MENU: u32 = 0xff67;
pub const PRINTSCREEN: u32 = 0xff61;
pub const EXECUTE: u32 = 0xff62;
pub const INSERT: u32 = 0xff63;
pub const UNDO: u32 = 0xff65;
pub const HELP: u32 = 0xff6a;
pub const MODE_SWITCH: u32 = 0xff7e;
pub const BREAK: u32 = 0xff6b;

/// F1..F24 helper.
pub fn function_key(n: u32) -> Option<u32> {
    if (1..=24).contains(&n) {
        Some(F1 + n - 1)
    } else {
        None
    }
}

// ---------------------------------------------------------------------------
// Media / XF86 keys (0x1008ff00 block)
// ---------------------------------------------------------------------------
pub const XF86_AUDIO_LOWER_VOLUME: u32 = 0x1008ff11;
pub const XF86_AUDIO_MUTE: u32 = 0x1008ff12;
pub const XF86_AUDIO_RAISE_VOLUME: u32 = 0x1008ff13;
pub const XF86_AUDIO_PLAY: u32 = 0x1008ff14;
pub const XF86_AUDIO_STOP: u32 = 0x1008ff15;
pub const XF86_AUDIO_PREV: u32 = 0x1008ff16;
pub const XF86_AUDIO_NEXT: u32 = 0x1008ff17;
pub const XF86_HOME_PAGE: u32 = 0x1008ff18;
pub const XF86_MAIL: u32 = 0x1008ff19;
pub const XF86_SEARCH: u32 = 0x1008ff1b;
pub const XF86_EJECT: u32 = 0x1008ff2c;
pub const XF86_SLEEP: u32 = 0x1008ff2f;
pub const XF86_FAVORITES: u32 = 0x1008ff30;
pub const XF86_AUDIO_PAUSE: u32 = 0x1008ff31;
pub const XF86_MY_COMPUTER: u32 = 0x1008ff33;
pub const XF86_CALCULATOR: u32 = 0x1008ff1d;
pub const XF86_BACK: u32 = 0x1008ff26;
pub const XF86_FORWARD: u32 = 0x1008ff27;
pub const XF86_REFRESH: u32 = 0x1008ff29;
pub const XF86_STOP: u32 = 0x1008ff28;
pub const XF86_POWER_OFF: u32 = 0x1008ff2a;
// XF86keysym.h audit additions (values verified against
// /usr/include/X11/XF86keysym.h, Debian 13 libx11-dev):
pub const XF86_WAKE_UP: u32 = 0x1008ff2b;
pub const XF86_SCREENSAVER: u32 = 0x1008ff2d;
pub const XF86_WWW: u32 = 0x1008ff2e;
pub const XF86_AUDIO_RECORD: u32 = 0x1008ff1c;
pub const XF86_AUDIO_MEDIA: u32 = 0x1008ff32;
pub const XF86_AUDIO_REWIND: u32 = 0x1008ff3e;
pub const XF86_AUDIO_FORWARD: u32 = 0x1008ff97;
pub const XF86_AUDIO_MIC_MUTE: u32 = 0x1008ffb2;
pub const XF86_MON_BRIGHTNESS_UP: u32 = 0x1008ff02;
pub const XF86_MON_BRIGHTNESS_DOWN: u32 = 0x1008ff03;
pub const XF86_KBD_LIGHT_ON_OFF: u32 = 0x1008ff04;
pub const XF86_KBD_BRIGHTNESS_UP: u32 = 0x1008ff05;
pub const XF86_KBD_BRIGHTNESS_DOWN: u32 = 0x1008ff06;
pub const XF86_LAUNCH1: u32 = 0x1008ff41; // … Launch9 = 0x1008ff49, LaunchA/B = 0x1008ff4a/4b
pub const XF86_LAUNCH9: u32 = 0x1008ff49;
pub const XF86_TOUCHPAD_TOGGLE: u32 = 0x1008ffa9;
pub const XF86_TOUCHPAD_ON: u32 = 0x1008ffb0;
pub const XF86_TOUCHPAD_OFF: u32 = 0x1008ffb1;
pub const XF86_TOOLS: u32 = 0x1008ff81;
pub const XF86_TERMINAL: u32 = 0x1008ff80;
pub const XF86_MAIL_FORWARD: u32 = 0x1008ff90;

// ---------------------------------------------------------------------------
// Dead keys (keysymdef.h 0xfe50..) — remap targets for compose-style keys.
// NOTE: the app itself does not implement dead-key composition; these are
// sent as plain keysyms for the remote X server to interpret.
// ---------------------------------------------------------------------------
pub const DEAD_GRAVE: u32 = 0xfe50;
pub const DEAD_ACUTE: u32 = 0xfe51;
pub const DEAD_CIRCUMFLEX: u32 = 0xfe52;
pub const DEAD_TILDE: u32 = 0xfe53;
pub const DEAD_PERISPOMENI: u32 = 0xfe53; // non-deprecated alias for dead_tilde
pub const DEAD_MACRON: u32 = 0xfe54;
pub const DEAD_BREVE: u32 = 0xfe55;
pub const DEAD_ABOVEDOT: u32 = 0xfe56;
pub const DEAD_DIAERESIS: u32 = 0xfe57;
pub const DEAD_ABOVERING: u32 = 0xfe58;
pub const DEAD_DOUBLEACUTE: u32 = 0xfe59;
pub const DEAD_CARON: u32 = 0xfe5a;
pub const DEAD_CEDILLA: u32 = 0xfe5b;
pub const DEAD_OGONEK: u32 = 0xfe5c;
pub const DEAD_IOTA: u32 = 0xfe5d;
pub const DEAD_VOICED_SOUND: u32 = 0xfe5e;
pub const DEAD_SEMIVOICED_SOUND: u32 = 0xfe5f;
pub const DEAD_BELOWDOT: u32 = 0xfe60;
pub const DEAD_HOOK: u32 = 0xfe61;
pub const DEAD_HORN: u32 = 0xfe62;
pub const DEAD_STROKE: u32 = 0xfe63;
pub const DEAD_ABOVECOMMA: u32 = 0xfe64;
pub const DEAD_PSILI: u32 = 0xfe64; // alias
pub const DEAD_ABOVEREVERSEDCOMMA: u32 = 0xfe65;
pub const DEAD_DASIA: u32 = 0xfe65; // alias
pub const DEAD_DOUBLEGRAVE: u32 = 0xfe66;
pub const DEAD_CURRENCY: u32 = 0xfe6f;

// ---------------------------------------------------------------------------
// ISO level/group control keys (keysymdef.h 0xfe01.. / 0xff7e)
// ---------------------------------------------------------------------------
pub const ISO_LEVEL2_LATCH: u32 = 0xfe02;
pub const ISO_LEVEL3_SHIFT: u32 = 0xfe03;
pub const ISO_LEVEL3_LATCH: u32 = 0xfe04;
pub const ISO_LEVEL3_LOCK: u32 = 0xfe05;
pub const ISO_GROUP_LATCH: u32 = 0xfe06;
pub const ISO_GROUP_LOCK: u32 = 0xfe07;
pub const ISO_NEXT_GROUP: u32 = 0xfe08;
pub const ISO_NEXT_GROUP_LOCK: u32 = 0xfe09;
pub const ISO_PREV_GROUP: u32 = 0xfe0a;
pub const ISO_PREV_GROUP_LOCK: u32 = 0xfe0b;
pub const ISO_FIRST_GROUP: u32 = 0xfe0c;
pub const ISO_FIRST_GROUP_LOCK: u32 = 0xfe0d;
pub const ISO_LAST_GROUP: u32 = 0xfe0e;
pub const ISO_LAST_GROUP_LOCK: u32 = 0xfe0f;
pub const ISO_LEVEL5_SHIFT: u32 = 0xfe11;
pub const ISO_LEVEL5_LATCH: u32 = 0xfe12;
pub const ISO_LEVEL5_LOCK: u32 = 0xfe13;
pub const ISO_LEFT_TAB: u32 = 0xfe20;
// ISO_Group_Shift == Mode_switch (0xff7e); reuse MODE_SWITCH.

// ---------------------------------------------------------------------------
// Euro / common Latin-1 supplement names used by remaps
// ---------------------------------------------------------------------------
pub const CENT: u32 = 0xa2;
pub const CURRENCY: u32 = 0xa4;
pub const BROKENBAR: u32 = 0xa6;
pub const COPYRIGHT: u32 = 0xa9;
pub const HYPHEN: u32 = 0xad;
pub const REGISTERED: u32 = 0xae;
pub const DEGREE: u32 = 0xb0;
pub const PLUSMINUS: u32 = 0xb1;
pub const ACUTE: u32 = 0xb4; // spacing acute accent (cf. dead_acute 0xfe51)
pub const MU: u32 = 0xb5; // micro sign
pub const PARAGRAPH: u32 = 0xb6;
pub const PERIODCENTERED: u32 = 0xb7;
pub const CEDILLA: u32 = 0xb8; // spacing cedilla (cf. dead_cedilla 0xfe5b)
pub const ONEQUARTER: u32 = 0xbc;
pub const ONEHALF: u32 = 0xbd;
pub const THREEQUARTERS: u32 = 0xbe;
pub const MULTIPLY: u32 = 0xd7;
pub const DIVISION: u32 = 0xf7;
pub const EURO_SIGN: u32 = 0x20ac;
pub const CLEAR: u32 = 0xff0b;

/// Name → keysym table (X11 style, lowercase; order matters for the reverse
/// lookup: the FIRST name for a keysym is the canonical one shown in the UI).
const NAME_TABLE: &[(&str, u32)] = &[
    // Modifiers
    ("shift_l", SHIFT_L),
    ("shift_r", SHIFT_R),
    ("control_l", CONTROL_L),
    ("control_r", CONTROL_R),
    ("ctrl_l", CONTROL_L),
    ("ctrl_r", CONTROL_R),
    ("caps_lock", CAPS_LOCK),
    ("shift_lock", SHIFT_LOCK),
    ("meta_l", META_L),
    ("meta_r", META_R),
    ("alt_l", ALT_L),
    ("alt_r", ALT_R),
    ("super_l", SUPER_L),
    ("super_r", SUPER_R),
    ("hyper_l", HYPER_L),
    ("hyper_r", HYPER_R),
    ("mode_switch", MODE_SWITCH),
    ("num_lock", NUM_LOCK),
    // Editing / navigation
    ("backspace", BACKSPACE),
    ("tab", TAB),
    ("return", RETURN),
    ("enter", RETURN),
    ("escape", ESCAPE),
    ("delete", 0xffff),
    ("insert", INSERT),
    ("undo", UNDO),
    ("help", HELP),
    ("break", BREAK),
    ("home", HOME),
    ("end", END),
    ("prior", PRIOR),
    ("page_up", PRIOR),
    ("next", NEXT),
    ("page_down", NEXT),
    ("left", LEFT),
    ("right", RIGHT),
    ("up", UP),
    ("down", DOWN),
    ("menu", MENU),
    ("printscreen", PRINTSCREEN),
    ("print", PRINTSCREEN),
    ("execute", EXECUTE),
    ("scroll_lock", SCROLL_LOCK),
    ("pause", PAUSE),
    // Japanese
    ("kanji", KANJI),
    ("muhenkan", MUHENKAN),
    ("henkan", HENKAN_MODE),
    ("henkan_mode", HENKAN_MODE),
    ("romaji", ROMAJI),
    ("hiragana", HIRAGANA),
    ("katakana", KATAKANA),
    ("hiragana_katakana", HIRAGANA_KATAKANA),
    ("zenkaku_hankaku", ZENKAKU_HANKAKU),
    ("kana_mode", KANA_MODE),
    ("kana", KANA_MODE),
    ("kana_shift", KANA_MODE),
    ("eisu_toggle", EISU_TOGGLE),
    ("eisu", EISU_TOGGLE),
    // Latin-1 punctuation commonly remapped
    ("space", SPACE),
    ("exclam", EXCLAM),
    ("quotedbl", QUOTEDBL),
    ("numbersign", NUMBERSIGN),
    ("dollar", DOLLAR),
    ("percent", PERCENT),
    ("ampersand", AMPERSAND),
    ("apostrophe", APOSTROPHE),
    ("parenleft", PARENLEFT),
    ("parenright", PARENRIGHT),
    ("asterisk", ASTERISK),
    ("plus", PLUS),
    ("comma", COMMA),
    ("minus", MINUS),
    ("period", PERIOD),
    ("slash", SLASH),
    ("colon", COLON),
    ("semicolon", SEMICOLON),
    ("less", LESS),
    ("equals", EQUALS),
    ("greater", GREATER),
    ("question", QUESTION),
    ("at", AT),
    ("bracketleft", BRACKETLEFT),
    ("backslash", 0x5c),
    ("bracketright", BRACKETRIGHT),
    ("asciicircum", ASCIICIRCUM),
    ("underscore", UNDERSCORE),
    ("grave", GRAVE),
    ("braceleft", BRACELEFT),
    ("bar", BAR),
    ("braceright", BRACERIGHT),
    ("asciitilde", TILDE),
    ("yen", 0xa5),
    ("notsign", 0xac),
    ("sterling", 0xa3),
    ("section", 0xa7),
    // Numpad
    ("kp_space", KP_SPACE),
    ("kp_tab", KP_TAB),
    ("kp_enter", KP_ENTER),
    ("kp_f1", KP_F1),
    ("kp_f2", KP_F2),
    ("kp_f3", KP_F3),
    ("kp_f4", KP_F4),
    ("kp_home", KP_HOME),
    ("kp_left", KP_LEFT),
    ("kp_up", KP_UP),
    ("kp_right", KP_RIGHT),
    ("kp_down", KP_DOWN),
    ("kp_prior", KP_PRIOR),
    ("kp_page_up", KP_PAGE_UP),
    ("kp_next", KP_NEXT),
    ("kp_page_down", KP_PAGE_DOWN),
    ("kp_end", KP_END),
    ("kp_begin", KP_BEGIN),
    ("kp_insert", KP_INSERT),
    ("kp_delete", KP_DELETE),
    ("kp_equal", KP_EQUAL),
    ("kp_multiply", KP_MULTIPLY),
    ("kp_add", KP_ADD),
    ("kp_separator", KP_SEPARATOR),
    ("kp_subtract", KP_SUBTRACT),
    ("kp_decimal", KP_DECIMAL),
    ("kp_divide", KP_DIVIDE),
    ("kp_0", KP_0),
    ("kp_1", KP_0 + 1),
    ("kp_2", KP_0 + 2),
    ("kp_3", KP_0 + 3),
    ("kp_4", KP_0 + 4),
    ("kp_5", KP_0 + 5),
    ("kp_6", KP_0 + 6),
    ("kp_7", KP_0 + 7),
    ("kp_8", KP_0 + 8),
    ("kp_9", KP_9),
    // XF86 media keys
    ("xf86audiolowervolume", XF86_AUDIO_LOWER_VOLUME),
    ("xf86audiomute", XF86_AUDIO_MUTE),
    ("xf86audioraisevolume", XF86_AUDIO_RAISE_VOLUME),
    ("xf86audioplay", XF86_AUDIO_PLAY),
    ("xf86audiostop", XF86_AUDIO_STOP),
    ("xf86audioprev", XF86_AUDIO_PREV),
    ("xf86audionext", XF86_AUDIO_NEXT),
    ("xf86audiopause", XF86_AUDIO_PAUSE),
    ("xf86homepage", XF86_HOME_PAGE),
    ("xf86mail", XF86_MAIL),
    ("xf86search", XF86_SEARCH),
    ("xf86eject", XF86_EJECT),
    ("xf86sleep", XF86_SLEEP),
    ("xf86favorites", XF86_FAVORITES),
    ("xf86mycomputer", XF86_MY_COMPUTER),
    ("xf86calculator", XF86_CALCULATOR),
    ("xf86back", XF86_BACK),
    ("xf86forward", XF86_FORWARD),
    ("xf86refresh", XF86_REFRESH),
    ("xf86stop", XF86_STOP),
    ("xf86poweroff", XF86_POWER_OFF),
    // XF86keysym.h audit additions
    ("xf86wakeup", XF86_WAKE_UP),
    ("xf86screensaver", XF86_SCREENSAVER),
    ("xf86www", XF86_WWW),
    ("xf86audiorecord", XF86_AUDIO_RECORD),
    ("xf86audiomedia", XF86_AUDIO_MEDIA),
    ("xf86audiorewind", XF86_AUDIO_REWIND),
    ("xf86audioforward", XF86_AUDIO_FORWARD),
    ("xf86audiomicmute", XF86_AUDIO_MIC_MUTE),
    ("xf86monbrightnessup", XF86_MON_BRIGHTNESS_UP),
    ("xf86monbrightnessdown", XF86_MON_BRIGHTNESS_DOWN),
    ("xf86kbdlightonoff", XF86_KBD_LIGHT_ON_OFF),
    ("xf86kbdbrightnessup", XF86_KBD_BRIGHTNESS_UP),
    ("xf86kbdbrightnessdown", XF86_KBD_BRIGHTNESS_DOWN),
    ("xf86launch1", XF86_LAUNCH1),
    ("xf86launch2", XF86_LAUNCH1 + 1),
    ("xf86launch3", XF86_LAUNCH1 + 2),
    ("xf86launch4", XF86_LAUNCH1 + 3),
    ("xf86launch5", XF86_LAUNCH1 + 4),
    ("xf86launch6", XF86_LAUNCH1 + 5),
    ("xf86launch7", XF86_LAUNCH1 + 6),
    ("xf86launch8", XF86_LAUNCH1 + 7),
    ("xf86launch9", XF86_LAUNCH9),
    ("xf86touchpadtoggle", XF86_TOUCHPAD_TOGGLE),
    ("xf86touchpadon", XF86_TOUCHPAD_ON),
    ("xf86touchpadoff", XF86_TOUCHPAD_OFF),
    ("xf86tools", XF86_TOOLS),
    ("xf86terminal", XF86_TERMINAL),
    ("xf86mailforward", XF86_MAIL_FORWARD),
    // Dead keys
    ("dead_grave", DEAD_GRAVE),
    ("dead_acute", DEAD_ACUTE),
    ("dead_circumflex", DEAD_CIRCUMFLEX),
    ("dead_tilde", DEAD_TILDE),
    ("dead_perispomeni", DEAD_PERISPOMENI),
    ("dead_macron", DEAD_MACRON),
    ("dead_breve", DEAD_BREVE),
    ("dead_abovedot", DEAD_ABOVEDOT),
    ("dead_diaeresis", DEAD_DIAERESIS),
    ("dead_abovering", DEAD_ABOVERING),
    ("dead_doubleacute", DEAD_DOUBLEACUTE),
    ("dead_caron", DEAD_CARON),
    ("dead_cedilla", DEAD_CEDILLA),
    ("dead_ogonek", DEAD_OGONEK),
    ("dead_iota", DEAD_IOTA),
    ("dead_voiced_sound", DEAD_VOICED_SOUND),
    ("dead_semivoiced_sound", DEAD_SEMIVOICED_SOUND),
    ("dead_belowdot", DEAD_BELOWDOT),
    ("dead_hook", DEAD_HOOK),
    ("dead_horn", DEAD_HORN),
    ("dead_stroke", DEAD_STROKE),
    ("dead_abovecomma", DEAD_ABOVECOMMA),
    ("dead_psili", DEAD_PSILI),
    ("dead_abovereversedcomma", DEAD_ABOVEREVERSEDCOMMA),
    ("dead_dasia", DEAD_DASIA),
    ("dead_doublegrave", DEAD_DOUBLEGRAVE),
    ("dead_currency", DEAD_CURRENCY),
    // ISO level / group control
    ("iso_level2_latch", ISO_LEVEL2_LATCH),
    ("iso_level3_shift", ISO_LEVEL3_SHIFT),
    ("iso_level3_latch", ISO_LEVEL3_LATCH),
    ("iso_level3_lock", ISO_LEVEL3_LOCK),
    ("iso_group_latch", ISO_GROUP_LATCH),
    ("iso_group_lock", ISO_GROUP_LOCK),
    ("iso_group_shift", MODE_SWITCH), // 0xff7e == Mode_switch
    ("iso_next_group", ISO_NEXT_GROUP),
    ("iso_next_group_lock", ISO_NEXT_GROUP_LOCK),
    ("iso_prev_group", ISO_PREV_GROUP),
    ("iso_prev_group_lock", ISO_PREV_GROUP_LOCK),
    ("iso_first_group", ISO_FIRST_GROUP),
    ("iso_first_group_lock", ISO_FIRST_GROUP_LOCK),
    ("iso_last_group", ISO_LAST_GROUP),
    ("iso_last_group_lock", ISO_LAST_GROUP_LOCK),
    ("iso_level5_shift", ISO_LEVEL5_SHIFT),
    ("iso_level5_latch", ISO_LEVEL5_LATCH),
    ("iso_level5_lock", ISO_LEVEL5_LOCK),
    ("iso_left_tab", ISO_LEFT_TAB),
    // Euro / common Latin-1 supplement
    ("eurosign", EURO_SIGN),
    ("cent", CENT),
    ("currency", CURRENCY),
    ("brokenbar", BROKENBAR),
    ("copyright", COPYRIGHT),
    ("registered", REGISTERED),
    ("hyphen", HYPHEN),
    ("degree", DEGREE),
    ("plusminus", PLUSMINUS),
    ("acute", ACUTE),
    ("mu", MU),
    ("paragraph", PARAGRAPH),
    ("periodcentered", PERIODCENTERED),
    ("cedilla", CEDILLA),
    ("onequarter", ONEQUARTER),
    ("onehalf", ONEHALF),
    ("threequarters", THREEQUARTERS),
    ("multiply", MULTIPLY),
    ("division", DIVISION),
    ("clear", CLEAR),
];

/// Decode a user-supplied keysym name (lowercase, from `[keymap]` remaps).
///
/// Accepts:
/// * plain names like `ctrl_l`, `kp_enter`, `f5`, `xf86audioraisevolume`
/// * a single character like `a` or `¥` (unicode code point, Latin-1 range)
/// * `0x…` hex and decimal numbers are handled by the caller (`keymap::mod`).
pub fn from_name(name: &str) -> Option<u32> {
    for (n, k) in NAME_TABLE {
        if *n == name {
            return Some(*k);
        }
    }
    // f1..f24
    if let Some(rest) = name.strip_prefix('f') {
        if let Ok(n) = rest.parse::<u32>() {
            return function_key(n);
        }
    }
    // Single character (unicode code point) e.g. "a", "¥", "€"
    let mut chars = name.chars();
    if let (Some(c), None) = (chars.next(), chars.next()) {
        if !c.is_control() {
            return Some(c as u32);
        }
    }
    None
}

/// Reverse lookup: the canonical name for a keysym (the FIRST table entry for
/// a value wins, so aliases like `page_up` or `ctrl_l` never shadow the
/// canonical `prior` / `control_l`). Returns `None` for keysyms without a
/// table name — unicode code points, which the UI renders as characters or
/// `0x…` hex instead.
pub fn name_of(keysym: u32) -> Option<&'static str> {
    for (n, k) in NAME_TABLE {
        if *k == keysym {
            return Some(n);
        }
    }
    // f1..f24 (0xffbe..0xffd5, contiguous)
    const F_NAMES: [&str; 24] = [
        "f1", "f2", "f3", "f4", "f5", "f6", "f7", "f8", "f9", "f10", "f11", "f12", "f13", "f14",
        "f15", "f16", "f17", "f18", "f19", "f20", "f21", "f22", "f23", "f24",
    ];
    if let Some(i) = (F1..=F24).position(|k| k == keysym) {
        return Some(F_NAMES[i]);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_common_names() {
        assert_eq!(from_name("ctrl_l"), Some(0xffe3));
        assert_eq!(from_name("control_l"), Some(0xffe3));
        assert_eq!(from_name("shift_r"), Some(0xffe2));
        assert_eq!(from_name("super_l"), Some(0xffeb));
        assert_eq!(from_name("alt_r"), Some(0xffea));
        assert_eq!(from_name("f1"), Some(0xffbe));
        assert_eq!(from_name("f12"), Some(0xffc9));
        assert_eq!(from_name("f13"), Some(0xffca));
        assert_eq!(from_name("f24"), Some(0xffd5));
        assert_eq!(from_name("kp_enter"), Some(0xff8d));
        assert_eq!(from_name("kp_5"), Some(0xffb5));
        assert_eq!(from_name("muhenkan"), Some(0xff22));
        assert_eq!(from_name("henkan"), Some(0xff23));
        assert_eq!(from_name("hiragana_katakana"), Some(0xff27));
        assert_eq!(from_name("romaji"), Some(0xff24));
        assert_eq!(from_name("zenkaku_hankaku"), Some(0xff2a));
        assert_eq!(from_name("kana"), Some(0xff2e));
        assert_eq!(from_name("eisu"), Some(0xff30));
        assert_eq!(from_name("yen"), Some(0xa5));
        assert_eq!(from_name("return"), Some(0xff0d));
    }

    #[test]
    fn decodes_xf86_names() {
        assert_eq!(from_name("xf86audioraisevolume"), Some(0x1008ff13));
        assert_eq!(from_name("xf86audiolowervolume"), Some(0x1008ff11));
        assert_eq!(from_name("xf86audiomute"), Some(0x1008ff12));
        assert_eq!(from_name("xf86audioplay"), Some(0x1008ff14));
        assert_eq!(from_name("xf86audionext"), Some(0x1008ff17));
        assert_eq!(from_name("xf86audioprev"), Some(0x1008ff16));
        assert_eq!(from_name("xf86audiostop"), Some(0x1008ff15));
    }

    #[test]
    fn single_char_and_rejects() {
        assert_eq!(from_name("a"), Some(0x61));
        // Uppercase single char → its own code point (capital-A keysym).
        assert_eq!(from_name("A"), Some(0x41));
        assert_eq!(from_name("no_such_keysym"), None);
        assert_eq!(from_name(""), None);
        assert_eq!(latin1('a'), Some(0x61));
        assert_eq!(latin1('¥'), Some(0xa5));
        assert_eq!(latin1('\0'), None);
        assert_eq!(latin1('™'), None); // not latin-1 (0x2122)
    }

    /// Completeness audit: names commonly used in remaps must decode.
    /// Values cross-checked against /usr/include/X11/keysymdef.h +
    /// /usr/include/X11/XF86keysym.h (Debian 13, libx11-dev).
    #[test]
    fn decodes_audit_additions() {
        // XF86 additions
        assert_eq!(from_name("xf86audiomicmute"), Some(0x1008ffb2));
        assert_eq!(from_name("xf86monbrightnessup"), Some(0x1008ff02));
        assert_eq!(from_name("xf86monbrightnessdown"), Some(0x1008ff03));
        assert_eq!(from_name("xf86kbdlightonoff"), Some(0x1008ff04));
        assert_eq!(from_name("xf86kbdbrightnessup"), Some(0x1008ff05));
        assert_eq!(from_name("xf86kbdbrightnessdown"), Some(0x1008ff06));
        assert_eq!(from_name("xf86launch1"), Some(0x1008ff41));
        assert_eq!(from_name("xf86launch5"), Some(0x1008ff45));
        assert_eq!(from_name("xf86launch9"), Some(0x1008ff49));
        assert_eq!(from_name("xf86www"), Some(0x1008ff2e));
        assert_eq!(from_name("xf86mail"), Some(0x1008ff19));
        assert_eq!(from_name("xf86touchpadtoggle"), Some(0x1008ffa9));
        assert_eq!(from_name("xf86wakeup"), Some(0x1008ff2b));
        assert_eq!(from_name("xf86screensaver"), Some(0x1008ff2d));
        // KP additions / corrections (KP_Down 0xff99, KP_Prior 0xff9a)
        assert_eq!(from_name("kp_down"), Some(0xff99));
        assert_eq!(from_name("kp_prior"), Some(0xff9a));
        assert_eq!(from_name("kp_page_up"), Some(0xff9a));
        assert_eq!(from_name("kp_page_down"), Some(0xff9b));
        assert_eq!(from_name("kp_separator"), Some(0xffac));
        assert_eq!(from_name("kp_decimal"), Some(0xffae));
        // Euro & Latin-1 names
        assert_eq!(from_name("eurosign"), Some(0x20ac));
        assert_eq!(from_name("currency"), Some(0xa4));
        assert_eq!(from_name("cent"), Some(0xa2));
        assert_eq!(from_name("degree"), Some(0xb0));
        assert_eq!(from_name("plusminus"), Some(0xb1));
        assert_eq!(from_name("multiply"), Some(0xd7));
        assert_eq!(from_name("division"), Some(0xf7));
        assert_eq!(from_name("onehalf"), Some(0xbd));
        // Dead keys
        assert_eq!(from_name("dead_grave"), Some(0xfe50));
        assert_eq!(from_name("dead_acute"), Some(0xfe51));
        assert_eq!(from_name("dead_circumflex"), Some(0xfe52));
        assert_eq!(from_name("dead_tilde"), Some(0xfe53));
        assert_eq!(from_name("dead_perispomeni"), Some(0xfe53));
        assert_eq!(from_name("dead_macron"), Some(0xfe54));
        assert_eq!(from_name("dead_breve"), Some(0xfe55));
        assert_eq!(from_name("dead_abovering"), Some(0xfe58));
        assert_eq!(from_name("dead_doubleacute"), Some(0xfe59));
        assert_eq!(from_name("dead_caron"), Some(0xfe5a));
        assert_eq!(from_name("dead_cedilla"), Some(0xfe5b));
        assert_eq!(from_name("dead_ogonek"), Some(0xfe5c));
        assert_eq!(from_name("dead_iota"), Some(0xfe5d));
        assert_eq!(from_name("dead_horn"), Some(0xfe62));
        // Dead names must not shadow the spacing accents…
        assert_eq!(from_name("grave"), Some(0x60));
        assert_eq!(from_name("cedilla"), Some(0xb8));
        assert_eq!(from_name("acute"), Some(0xb4));
        // ISO level/group control
        assert_eq!(from_name("iso_level3_shift"), Some(0xfe03));
        assert_eq!(from_name("iso_level3_latch"), Some(0xfe04));
        assert_eq!(from_name("iso_level3_lock"), Some(0xfe05));
        assert_eq!(from_name("iso_level5_shift"), Some(0xfe11));
        assert_eq!(from_name("iso_level5_lock"), Some(0xfe13));
        assert_eq!(from_name("iso_next_group"), Some(0xfe08));
        assert_eq!(from_name("iso_prev_group"), Some(0xfe0a));
        assert_eq!(from_name("iso_first_group"), Some(0xfe0c));
        assert_eq!(from_name("iso_last_group"), Some(0xfe0e));
        assert_eq!(from_name("iso_group_shift"), Some(0xff7e));
        // mode_switch unchanged
        assert_eq!(from_name("mode_switch"), Some(0xff7e));
        // F-key stop was wrong before the audit (0x1008ff2d = ScreenSaver)
        assert_eq!(from_name("xf86stop"), Some(0x1008ff28));
    }

    #[test]
    fn name_of_reverse_lookup() {
        assert_eq!(name_of(CONTROL_L), Some("control_l"));
        assert_eq!(name_of(ALT_L), Some("alt_l"));
        assert_eq!(name_of(SHIFT_R), Some("shift_r"));
        assert_eq!(name_of(RETURN), Some("return"));
        assert_eq!(name_of(MUHENKAN), Some("muhenkan"));
        assert_eq!(name_of(KP_ENTER), Some("kp_enter"));
        assert_eq!(name_of(KP_DOWN), Some("kp_down"));
        assert_eq!(name_of(KP_PRIOR), Some("kp_prior"));
        assert_eq!(name_of(F1), Some("f1"));
        assert_eq!(name_of(F1 + 11), Some("f12"));
        assert_eq!(name_of(F1 + 12), Some("f13"));
        assert_eq!(name_of(F24), Some("f24"));
        assert_eq!(
            name_of(XF86_AUDIO_RAISE_VOLUME),
            Some("xf86audioraisevolume")
        );
        assert_eq!(name_of(XF86_WWW), Some("xf86www"));
        assert_eq!(name_of(DEAD_GRAVE), Some("dead_grave"));
        assert_eq!(name_of(ISO_LEVEL3_SHIFT), Some("iso_level3_shift"));
        assert_eq!(name_of(MODE_SWITCH), Some("mode_switch"));
        // No name for plain unicode keysyms without table entries (the UI
        // renders those as characters/hex instead).
        assert_eq!(name_of(0x61), None);
        assert_eq!(name_of(0x12345678), None);
    }
}
