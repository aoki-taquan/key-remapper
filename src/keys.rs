//! Key name table.
//!
//! Every key is represented as a HID usage (page, id). Names follow Karabiner-Elements'
//! `key_code` / `consumer_key_code` and so on, and common aliases are accepted too.
//! Keyboard-page keys also carry their macOS virtual keycode (kVK_*), which is used
//! in event tap (standalone) mode.

use std::fmt;

pub const PAGE_GENERIC_DESKTOP: u16 = 0x01;
pub const PAGE_KEYBOARD: u16 = 0x07;
pub const PAGE_BUTTON: u16 = 0x09;
pub const PAGE_CONSUMER: u16 = 0x0C;
pub const PAGE_APPLE_TOP_CASE: u16 = 0x00FF;
pub const PAGE_APPLE_KEYBOARD: u16 = 0xFF01;

#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Usage {
    pub page: u16,
    pub id: u16,
}

impl Usage {
    pub const fn new(page: u16, id: u16) -> Usage {
        Usage { page, id }
    }
    pub const fn kb(id: u16) -> Usage {
        Usage {
            page: PAGE_KEYBOARD,
            id,
        }
    }
    pub const fn button(n: u16) -> Usage {
        Usage {
            page: PAGE_BUTTON,
            id: n,
        }
    }

    /// hidutil UserKeyMapping format
    pub fn hidutil(self) -> u64 {
        ((self.page as u64) << 32) | self.id as u64
    }

    pub fn is_modifier(self) -> bool {
        self.page == PAGE_KEYBOARD && (0xE0..=0xE7).contains(&self.id)
    }

    pub fn is_fn(self) -> bool {
        self == FN
    }

    pub fn is_button(self) -> bool {
        self.page == PAGE_BUTTON
    }

    /// Modifier bit in the HID keyboard report
    pub fn modifier_bit(self) -> u8 {
        if self.is_modifier() { 1 << (self.id - 0xE0) } else { 0 }
    }

    /// Modifier kind, without left/right distinction
    pub fn mod_class(self) -> Mods {
        if self.is_fn() {
            return Mods::FN;
        }
        if !self.is_modifier() {
            return Mods::NONE;
        }
        match (self.id - 0xE0) % 4 {
            0 => Mods::CTRL,
            1 => Mods::SHIFT,
            2 => Mods::OPT,
            _ => Mods::CMD,
        }
    }

    pub fn name(self) -> String {
        match KEYS.iter().find(|k| k.usage == self) {
            Some(k) => k.name.to_string(),
            None => format!("{:#06x}:{:#06x}", self.page, self.id),
        }
    }

    pub fn vk(self) -> Option<u16> {
        KEYS.iter().find(|k| k.usage == self).and_then(|k| k.vk)
    }

    pub fn is_letter(self) -> bool {
        self.page == PAGE_KEYBOARD && (0x04..=0x1D).contains(&self.id)
    }
    pub fn is_digit(self) -> bool {
        self.page == PAGE_KEYBOARD && (0x1E..=0x27).contains(&self.id)
    }
}

impl fmt::Debug for Usage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.name())
    }
}

pub const FN: Usage = Usage::new(PAGE_APPLE_TOP_CASE, 0x03);
pub const LEFT_CONTROL: Usage = Usage::kb(0xE0);
pub const LEFT_SHIFT: Usage = Usage::kb(0xE1);
pub const LEFT_OPTION: Usage = Usage::kb(0xE2);
pub const LEFT_COMMAND: Usage = Usage::kb(0xE3);
pub const RIGHT_CONTROL: Usage = Usage::kb(0xE4);
pub const RIGHT_SHIFT: Usage = Usage::kb(0xE5);
pub const RIGHT_OPTION: Usage = Usage::kb(0xE6);
pub const RIGHT_COMMAND: Usage = Usage::kb(0xE7);

#[derive(Debug, Clone, Copy)]
pub struct KeyDef {
    pub name: &'static str,
    pub aliases: &'static [&'static str],
    pub usage: Usage,
    pub vk: Option<u16>,
}

macro_rules! keys {
    ($( $name:literal [$($alias:literal),*] $page:expr, $id:expr, $vk:expr; )*) => {
        pub static KEYS: &[KeyDef] = &[
            $( KeyDef { name: $name, aliases: &[$($alias),*], usage: Usage::new($page, $id), vk: $vk }, )*
        ];
    };
}

const K: u16 = PAGE_KEYBOARD;
const C: u16 = PAGE_CONSUMER;
const T: u16 = PAGE_APPLE_TOP_CASE;
const A: u16 = PAGE_APPLE_KEYBOARD;
const B: u16 = PAGE_BUTTON;

keys! {
    "a" [] K, 0x04, Some(0);
    "b" [] K, 0x05, Some(11);
    "c" [] K, 0x06, Some(8);
    "d" [] K, 0x07, Some(2);
    "e" [] K, 0x08, Some(14);
    "f" [] K, 0x09, Some(3);
    "g" [] K, 0x0A, Some(5);
    "h" [] K, 0x0B, Some(4);
    "i" [] K, 0x0C, Some(34);
    "j" [] K, 0x0D, Some(38);
    "k" [] K, 0x0E, Some(40);
    "l" [] K, 0x0F, Some(37);
    "m" [] K, 0x10, Some(46);
    "n" [] K, 0x11, Some(45);
    "o" [] K, 0x12, Some(31);
    "p" [] K, 0x13, Some(35);
    "q" [] K, 0x14, Some(12);
    "r" [] K, 0x15, Some(15);
    "s" [] K, 0x16, Some(1);
    "t" [] K, 0x17, Some(17);
    "u" [] K, 0x18, Some(32);
    "v" [] K, 0x19, Some(9);
    "w" [] K, 0x1A, Some(13);
    "x" [] K, 0x1B, Some(7);
    "y" [] K, 0x1C, Some(16);
    "z" [] K, 0x1D, Some(6);
    "1" [] K, 0x1E, Some(18);
    "2" [] K, 0x1F, Some(19);
    "3" [] K, 0x20, Some(20);
    "4" [] K, 0x21, Some(21);
    "5" [] K, 0x22, Some(23);
    "6" [] K, 0x23, Some(22);
    "7" [] K, 0x24, Some(26);
    "8" [] K, 0x25, Some(28);
    "9" [] K, 0x26, Some(25);
    "0" [] K, 0x27, Some(29);
    "return_or_enter" ["return", "enter"] K, 0x28, Some(36);
    "escape" ["esc"] K, 0x29, Some(53);
    "delete_or_backspace" ["backspace"] K, 0x2A, Some(51);
    "tab" [] K, 0x2B, Some(48);
    "spacebar" ["space"] K, 0x2C, Some(49);
    "hyphen" ["minus"] K, 0x2D, Some(27);
    "equal_sign" ["equal"] K, 0x2E, Some(24);
    "open_bracket" [] K, 0x2F, Some(33);
    "close_bracket" [] K, 0x30, Some(30);
    "backslash" [] K, 0x31, Some(42);
    "non_us_pound" [] K, 0x32, None;
    "semicolon" [] K, 0x33, Some(41);
    "quote" [] K, 0x34, Some(39);
    "grave_accent_and_tilde" ["grave"] K, 0x35, Some(50);
    "comma" [] K, 0x36, Some(43);
    "period" [] K, 0x37, Some(47);
    "slash" [] K, 0x38, Some(44);
    "caps_lock" [] K, 0x39, Some(57);
    "f1" [] K, 0x3A, Some(122);
    "f2" [] K, 0x3B, Some(120);
    "f3" [] K, 0x3C, Some(99);
    "f4" [] K, 0x3D, Some(118);
    "f5" [] K, 0x3E, Some(96);
    "f6" [] K, 0x3F, Some(97);
    "f7" [] K, 0x40, Some(98);
    "f8" [] K, 0x41, Some(100);
    "f9" [] K, 0x42, Some(101);
    "f10" [] K, 0x43, Some(109);
    "f11" [] K, 0x44, Some(103);
    "f12" [] K, 0x45, Some(111);
    "print_screen" [] K, 0x46, None;
    "scroll_lock" [] K, 0x47, None;
    "pause" [] K, 0x48, None;
    "insert" ["help"] K, 0x49, Some(114);
    "home" [] K, 0x4A, Some(115);
    "page_up" [] K, 0x4B, Some(116);
    "delete_forward" ["forward_delete"] K, 0x4C, Some(117);
    "end" [] K, 0x4D, Some(119);
    "page_down" [] K, 0x4E, Some(121);
    "right_arrow" ["right"] K, 0x4F, Some(124);
    "left_arrow" ["left"] K, 0x50, Some(123);
    "down_arrow" ["down"] K, 0x51, Some(125);
    "up_arrow" ["up"] K, 0x52, Some(126);
    "keypad_num_lock" ["keypad_clear"] K, 0x53, Some(71);
    "keypad_slash" [] K, 0x54, Some(75);
    "keypad_asterisk" [] K, 0x55, Some(67);
    "keypad_hyphen" [] K, 0x56, Some(78);
    "keypad_plus" [] K, 0x57, Some(69);
    "keypad_enter" [] K, 0x58, Some(76);
    "keypad_1" [] K, 0x59, Some(83);
    "keypad_2" [] K, 0x5A, Some(84);
    "keypad_3" [] K, 0x5B, Some(85);
    "keypad_4" [] K, 0x5C, Some(86);
    "keypad_5" [] K, 0x5D, Some(87);
    "keypad_6" [] K, 0x5E, Some(88);
    "keypad_7" [] K, 0x5F, Some(89);
    "keypad_8" [] K, 0x60, Some(91);
    "keypad_9" [] K, 0x61, Some(92);
    "keypad_0" [] K, 0x62, Some(82);
    "keypad_period" [] K, 0x63, Some(65);
    "non_us_backslash" [] K, 0x64, Some(10);
    "application" ["menu"] K, 0x65, Some(110);
    "keypad_equal_sign" [] K, 0x67, Some(81);
    "f13" [] K, 0x68, Some(105);
    "f14" [] K, 0x69, Some(107);
    "f15" [] K, 0x6A, Some(113);
    "f16" [] K, 0x6B, Some(106);
    "f17" [] K, 0x6C, Some(64);
    "f18" [] K, 0x6D, Some(79);
    "f19" [] K, 0x6E, Some(80);
    "f20" [] K, 0x6F, Some(90);
    "f21" [] K, 0x70, None;
    "f22" [] K, 0x71, None;
    "f23" [] K, 0x72, None;
    "f24" [] K, 0x73, None;
    "keypad_comma" [] K, 0x85, Some(95);
    "international1" ["jis_underscore", "ro"] K, 0x87, Some(94);
    "international3" ["jis_yen", "yen"] K, 0x89, Some(93);
    "japanese_kana" ["kana", "lang1"] K, 0x90, Some(104);
    "japanese_eisuu" ["eisuu", "eisu", "lang2"] K, 0x91, Some(102);
    "left_control" ["left_ctrl"] K, 0xE0, Some(59);
    "left_shift" [] K, 0xE1, Some(56);
    "left_option" ["left_alt"] K, 0xE2, Some(58);
    "left_command" ["left_cmd", "left_gui"] K, 0xE3, Some(55);
    "right_control" ["right_ctrl"] K, 0xE4, Some(62);
    "right_shift" [] K, 0xE5, Some(60);
    "right_option" ["right_alt"] K, 0xE6, Some(61);
    "right_command" ["right_cmd", "right_gui"] K, 0xE7, Some(54);

    // Apple vendor top case
    "fn" ["globe", "keyboard_fn"] T, 0x03, Some(63);
    "illumination_toggle" [] T, 0x07, None;
    "illumination_up" [] T, 0x08, None;
    "illumination_down" [] T, 0x09, None;

    // Apple vendor keyboard
    "spotlight" [] A, 0x01, None;
    "dashboard" [] A, 0x02, None;
    "launchpad" [] A, 0x04, None;
    "mission_control" ["expose_all"] A, 0x10, None;
    "expose_desktop" ["show_desktop"] A, 0x11, None;
    "apple_brightness_up" [] A, 0x20, None;
    "apple_brightness_down" [] A, 0x21, None;
    "language" [] A, 0x30, None;

    // Consumer
    "display_brightness_increment" ["brightness_up"] C, 0x6F, None;
    "display_brightness_decrement" ["brightness_down"] C, 0x70, None;
    "fast_forward" [] C, 0xB3, None;
    "rewind" [] C, 0xB4, None;
    "scan_next_track" ["next_track"] C, 0xB5, None;
    "scan_previous_track" ["previous_track", "prev_track"] C, 0xB6, None;
    "eject" [] C, 0xB8, None;
    "play_or_pause" ["play_pause"] C, 0xCD, None;
    "dictation" ["voice_command"] C, 0xCF, None;
    "mute" [] C, 0xE2, None;
    "volume_increment" ["volume_up"] C, 0xE9, None;
    "volume_decrement" ["volume_down"] C, 0xEA, None;
    "al_terminal_lock_or_screensaver" ["lock_screen"] C, 0x19E, None;
    "ac_search" [] C, 0x221, None;

    // Mouse buttons
    "button1" ["mouse1", "left_click"] B, 1, None;
    "button2" ["mouse2", "right_click"] B, 2, None;
    "button3" ["mouse3", "middle_click"] B, 3, None;
    "button4" ["mouse4"] B, 4, None;
    "button5" ["mouse5"] B, 5, None;
    "button6" [] B, 6, None;
    "button7" [] B, 7, None;
    "button8" [] B, 8, None;
}

pub fn lookup(name: &str) -> Option<Usage> {
    let name = name.trim().to_ascii_lowercase();
    if let Some(k) = KEYS
        .iter()
        .find(|k| k.name == name || k.aliases.contains(&name.as_str()))
    {
        return Some(k.usage);
    }
    // button9..button32
    if let Some(n) = name.strip_prefix("button").and_then(|n| n.parse::<u16>().ok())
        && (1..=32).contains(&n)
    {
        return Some(Usage::button(n));
    }
    None
}

pub fn by_vk(vk: u16) -> Option<Usage> {
    KEYS.iter().find(|k| k.vk == Some(vk)).map(|k| k.usage)
}

// ---- Modifier kinds --------------------------------------------------------------

/// A set of modifiers (left/right not distinguished).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
pub struct Mods(pub u8);

impl Mods {
    pub const NONE: Mods = Mods(0);
    pub const CMD: Mods = Mods(1);
    pub const SHIFT: Mods = Mods(2);
    pub const CTRL: Mods = Mods(4);
    pub const OPT: Mods = Mods(8);
    pub const FN: Mods = Mods(16);
    pub const ALL: Mods = Mods(31);

    pub fn parse(name: &str) -> Option<Mods> {
        Some(match name.trim().to_ascii_lowercase().as_str() {
            "cmd" | "command" | "left_command" | "right_command" | "left_cmd" | "right_cmd" => Mods::CMD,
            "shift" | "left_shift" | "right_shift" => Mods::SHIFT,
            "ctrl" | "control" | "left_control" | "right_control" | "left_ctrl" | "right_ctrl" => Mods::CTRL,
            "opt" | "option" | "alt" | "left_option" | "right_option" | "left_alt" | "right_alt" => Mods::OPT,
            "fn" => Mods::FN,
            "any" => Mods::ALL,
            _ => return None,
        })
    }

    /// Like `parse`, and also the specific key when the name says which side: `right_cmd` is
    /// (CMD, Some(RIGHT_COMMAND)), `cmd` is (CMD, None)
    pub fn parse_sided(name: &str) -> Option<(Mods, Option<Usage>)> {
        let n = name.trim().to_ascii_lowercase();
        let m = Mods::parse(&n)?;
        let side = (n.starts_with("left_") || n.starts_with("right_"))
            .then(|| modifier_usage(&n))
            .flatten();
        Some((m, side))
    }

    pub fn contains(self, o: Mods) -> bool {
        self.0 & o.0 == o.0
    }
    pub fn union(self, o: Mods) -> Mods {
        Mods(self.0 | o.0)
    }
    pub fn minus(self, o: Mods) -> Mods {
        Mods(self.0 & !o.0)
    }
    pub fn is_empty(self) -> bool {
        self.0 == 0
    }
}

/// Modifier name -> usage used for output (cmd -> left_command, right_cmd -> right_command)
pub fn modifier_usage(name: &str) -> Option<Usage> {
    Some(match name.trim().to_ascii_lowercase().as_str() {
        "cmd" | "command" | "left_command" | "left_cmd" | "left_gui" => LEFT_COMMAND,
        "right_command" | "right_cmd" | "right_gui" => RIGHT_COMMAND,
        "shift" | "left_shift" => LEFT_SHIFT,
        "right_shift" => RIGHT_SHIFT,
        "ctrl" | "control" | "left_control" | "left_ctrl" => LEFT_CONTROL,
        "right_control" | "right_ctrl" => RIGHT_CONTROL,
        "opt" | "option" | "alt" | "left_option" | "left_alt" => LEFT_OPTION,
        "right_option" | "right_alt" => RIGHT_OPTION,
        "fn" | "globe" => FN,
        _ => return None,
    })
}

// ---- CGEventFlags (for standalone mode) ------------------------------------------

pub const FLAG_SHIFT: u64 = 0x0002_0000;
pub const FLAG_CONTROL: u64 = 0x0004_0000;
pub const FLAG_OPTION: u64 = 0x0008_0000;
pub const FLAG_COMMAND: u64 = 0x0010_0000;
pub const FLAG_NUMPAD: u64 = 0x0020_0000;
pub const FLAG_FN: u64 = 0x0080_0000;
pub const FLAG_NONCOALESCED: u64 = 0x0000_0100;

/// Build CGEventFlags from the currently pressed modifiers.
pub fn flags_for(pressed: impl Iterator<Item = Usage>) -> u64 {
    let mut f = FLAG_NONCOALESCED;
    for u in pressed {
        f |= match u {
            LEFT_CONTROL => FLAG_CONTROL | 0x0001,
            RIGHT_CONTROL => FLAG_CONTROL | 0x2000,
            LEFT_SHIFT => FLAG_SHIFT | 0x0002,
            RIGHT_SHIFT => FLAG_SHIFT | 0x0004,
            LEFT_COMMAND => FLAG_COMMAND | 0x0008,
            RIGHT_COMMAND => FLAG_COMMAND | 0x0010,
            LEFT_OPTION => FLAG_OPTION | 0x0020,
            RIGHT_OPTION => FLAG_OPTION | 0x0040,
            FN => FLAG_FN,
            _ => 0,
        };
    }
    f
}

/// From flagsChanged flags, return whether that modifier (vk) is pressed. None if it is not a modifier.
pub fn modifier_pressed(vk: u16, flags: u64) -> Option<bool> {
    let bit = match vk {
        55 => 0x0008,
        54 => 0x0010,
        56 => 0x0002,
        60 => 0x0004,
        59 => 0x0001,
        62 => 0x2000,
        58 => 0x0020,
        61 => 0x0040,
        63 => FLAG_FN,
        _ => return None,
    };
    Some(flags & bit != 0)
}

/// Flags macOS adds when the key is actually pressed (e.g. fn/numpad on arrow keys).
pub fn implicit_flags(vk: u16) -> u64 {
    match vk {
        123..=126 => FLAG_FN | FLAG_NUMPAD,
        114..=122 => FLAG_FN,
        65 | 67 | 69 | 71 | 75 | 76 | 78 | 81..=89 | 91 | 92 => FLAG_NUMPAD,
        _ => 0,
    }
}

/// Which layout macOS reads the virtual keyboard with, for `text:` (settings.text_layout)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TextLayout {
    #[default]
    Us,
    Jis,
}

/// Modifiers to hold while typing a character
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct TextMods {
    pub shift: bool,
    pub option: bool,
}

/// The key and modifiers that type one character on the given layout
pub fn text_key(c: char, layout: TextLayout) -> Option<(Usage, TextMods)> {
    let plain = |id| Some((Usage::kb(id), TextMods::default()));
    let shift = |id| {
        Some((
            Usage::kb(id),
            TextMods {
                shift: true,
                option: false,
            },
        ))
    };
    if layout == TextLayout::Jis {
        // The keys of a JIS keyboard that differ from US. Everything else falls through to the US table.
        // Checked against macOS itself: every printable ASCII character and the yen sign, translated with
        // UCKeyTranslate from this table's keys under the ABC layout with a JIS keyboard type, gives the
        // character back (and the US table does under an ANSI keyboard type)
        match c {
            '"' => return shift(0x1F),
            '&' => return shift(0x23),
            '\'' => return shift(0x24),
            '(' => return shift(0x25),
            ')' => return shift(0x26),
            '=' => return shift(0x2D),
            '^' => return plain(0x2E),
            '~' => return shift(0x2E),
            '@' => return plain(0x2F),
            '`' => return shift(0x2F),
            '[' => return plain(0x30),
            '{' => return shift(0x30),
            ']' => return plain(0x31),
            '}' => return shift(0x31),
            '+' => return shift(0x33),
            ':' => return plain(0x34),
            '*' => return shift(0x34),
            // The key left of right Shift ("ro")
            '_' => return shift(0x87),
            // The yen key, left of Delete. With Option it types a backslash whatever the "yen key" preference says
            '¥' => return plain(0x89),
            '|' => return shift(0x89),
            '\\' => {
                return Some((
                    Usage::kb(0x89),
                    TextMods {
                        shift: false,
                        option: true,
                    },
                ));
            }
            _ => {}
        }
    }
    ascii_key(c).map(|(u, s)| {
        (
            u,
            TextMods {
                shift: s,
                option: false,
            },
        )
    })
}

/// The key, and whether Shift is needed, to type one ASCII character on a US layout.
pub fn ascii_key(c: char) -> Option<(Usage, bool)> {
    let lower = |id| Some((Usage::kb(id), false));
    let upper = |id| Some((Usage::kb(id), true));
    match c {
        'a'..='z' => lower(0x04 + (c as u16 - 'a' as u16)),
        'A'..='Z' => upper(0x04 + (c as u16 - 'A' as u16)),
        '1'..='9' => lower(0x1E + (c as u16 - '1' as u16)),
        '0' => lower(0x27),
        '!' => upper(0x1E),
        '@' => upper(0x1F),
        '#' => upper(0x20),
        '$' => upper(0x21),
        '%' => upper(0x22),
        '^' => upper(0x23),
        '&' => upper(0x24),
        '*' => upper(0x25),
        '(' => upper(0x26),
        ')' => upper(0x27),
        '\n' => lower(0x28),
        '\t' => lower(0x2B),
        ' ' => lower(0x2C),
        '-' => lower(0x2D),
        '_' => upper(0x2D),
        '=' => lower(0x2E),
        '+' => upper(0x2E),
        '[' => lower(0x2F),
        '{' => upper(0x2F),
        ']' => lower(0x30),
        '}' => upper(0x30),
        '\\' => lower(0x31),
        '|' => upper(0x31),
        ';' => lower(0x33),
        ':' => upper(0x33),
        '\'' => lower(0x34),
        '"' => upper(0x34),
        '`' => lower(0x35),
        '~' => upper(0x35),
        ',' => lower(0x36),
        '<' => upper(0x36),
        '.' => lower(0x37),
        '>' => upper(0x37),
        '/' => lower(0x38),
        '?' => upper(0x38),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_unique() {
        let mut seen = std::collections::HashSet::new();
        for k in KEYS {
            assert!(seen.insert(k.name), "dup {}", k.name);
            for a in k.aliases {
                assert!(seen.insert(*a), "dup alias {a}");
            }
        }
        let mut usages = std::collections::HashSet::new();
        for k in KEYS {
            assert!(usages.insert(k.usage), "dup usage {}", k.name);
        }
    }

    #[test]
    fn lookup_and_classes() {
        assert_eq!(lookup("Esc"), Some(Usage::kb(0x29)));
        assert_eq!(lookup("caps_lock").unwrap().hidutil(), 0x7_0000_0039);
        assert_eq!(lookup("fn").unwrap().hidutil(), 0xFF_0000_0003);
        assert_eq!(lookup("button12"), Some(Usage::button(12)));
        assert_eq!(RIGHT_COMMAND.mod_class(), Mods::CMD);
        assert_eq!(LEFT_OPTION.mod_class(), Mods::OPT);
        assert_eq!(RIGHT_SHIFT.modifier_bit(), 0x20);
        assert_eq!(LEFT_COMMAND.vk(), Some(55));
    }

    #[test]
    fn jis_text() {
        let key = |c| text_key(c, TextLayout::Jis).unwrap();
        // Letters, digits and what sits in the same place on both layouts
        for c in "azAZ059,<.>/?!#$% \n".chars() {
            assert_eq!(text_key(c, TextLayout::Jis), text_key(c, TextLayout::Us), "{c:?}");
        }
        // Where JIS differs from US
        assert_eq!(
            key('"'),
            (
                Usage::kb(0x1F),
                TextMods {
                    shift: true,
                    option: false
                }
            )
        );
        assert_eq!(key('@'), (Usage::kb(0x2F), TextMods::default()));
        assert_eq!(
            key('='),
            (
                Usage::kb(0x2D),
                TextMods {
                    shift: true,
                    option: false
                }
            )
        );
        assert_eq!(
            key('_'),
            (
                Usage::kb(0x87),
                TextMods {
                    shift: true,
                    option: false
                }
            )
        );
        assert_eq!(
            key('\\'),
            (
                Usage::kb(0x89),
                TextMods {
                    shift: false,
                    option: true
                }
            )
        );
        // Every printable ASCII character can be typed on both
        for c in ' '..='~' {
            assert!(text_key(c, TextLayout::Us).is_some(), "us {c:?}");
            assert!(text_key(c, TextLayout::Jis).is_some(), "jis {c:?}");
        }
        // No two characters share a key and modifiers
        let mut seen = std::collections::HashMap::new();
        for c in ' '..='~' {
            if let Some(other) = seen.insert(key(c), c) {
                panic!("{c:?} and {other:?} are typed the same way");
            }
        }
        assert_eq!(text_key('あ', TextLayout::Jis), None);
    }

    #[test]
    fn ascii() {
        assert_eq!(ascii_key('A'), Some((Usage::kb(0x04), true)));
        assert_eq!(ascii_key('?'), Some((Usage::kb(0x38), true)));
        assert_eq!(ascii_key('あ'), None);
    }
}
