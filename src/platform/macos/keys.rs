//! Keys: macOS key codes (`kVK_*`, which name a key by its place on an ANSI keyboard) as the
//! Windows virtual-key codes the keymap is built from (`config.rs` `key_vk`), and the
//! modifier flags as lattice's.
//!
//! `super` is Command, the Mac's main modifier, so the default binds (super+1 for workspace 1)
//! are Command+1. They take those keys from apps (Command+1 in a browser, Command+Space from
//! Spotlight) for as long as lattice runs. `alt` is Option; Ctrl and Shift are themselves.

use super::ffi::{kCGEventFlagMaskAlternate, kCGEventFlagMaskCommand, kCGEventFlagMaskControl, kCGEventFlagMaskShift};
use crate::config::{MOD_ALT, MOD_CTRL, MOD_SHIFT, MOD_SUPER};

pub const ESCAPE: u16 = 0x35;

/// lattice's modifiers from a CGEvent's flags.
pub fn mods(flags: u64) -> u8 {
    let mut m = 0;
    if flags & kCGEventFlagMaskCommand != 0 {
        m |= MOD_SUPER;
    }
    if flags & kCGEventFlagMaskShift != 0 {
        m |= MOD_SHIFT;
    }
    if flags & kCGEventFlagMaskControl != 0 {
        m |= MOD_CTRL;
    }
    if flags & kCGEventFlagMaskAlternate != 0 {
        m |= MOD_ALT;
    }
    m
}

/// The Windows virtual-key code for a macOS key code; None for keys the keymap can't name
/// (modifiers among them).
pub fn vk(code: u16) -> Option<u32> {
    let letter = |c: u8| Some(c as u32);
    match code {
        0x00 => letter(b'A'),
        0x01 => letter(b'S'),
        0x02 => letter(b'D'),
        0x03 => letter(b'F'),
        0x04 => letter(b'H'),
        0x05 => letter(b'G'),
        0x06 => letter(b'Z'),
        0x07 => letter(b'X'),
        0x08 => letter(b'C'),
        0x09 => letter(b'V'),
        0x0B => letter(b'B'),
        0x0C => letter(b'Q'),
        0x0D => letter(b'W'),
        0x0E => letter(b'E'),
        0x0F => letter(b'R'),
        0x10 => letter(b'Y'),
        0x11 => letter(b'T'),
        0x12 => letter(b'1'),
        0x13 => letter(b'2'),
        0x14 => letter(b'3'),
        0x15 => letter(b'4'),
        0x16 => letter(b'6'),
        0x17 => letter(b'5'),
        0x18 => Some(0xBB), // = (plus)
        0x19 => letter(b'9'),
        0x1A => letter(b'7'),
        0x1B => Some(0xBD), // -
        0x1C => letter(b'8'),
        0x1D => letter(b'0'),
        0x1E => Some(0xDD), // ]
        0x1F => letter(b'O'),
        0x20 => letter(b'U'),
        0x21 => Some(0xDB), // [
        0x22 => letter(b'I'),
        0x23 => letter(b'P'),
        0x24 => Some(0x0D), // Return
        0x25 => letter(b'L'),
        0x26 => letter(b'J'),
        0x27 => Some(0xDE), // '
        0x28 => letter(b'K'),
        0x29 => Some(0xBA), // ;
        0x2A => Some(0xDC), // backslash
        0x2B => Some(0xBC), // ,
        0x2C => Some(0xBF), // /
        0x2D => letter(b'N'),
        0x2E => letter(b'M'),
        0x2F => Some(0xBE), // .
        0x30 => Some(0x09), // Tab
        0x31 => Some(0x20), // Space
        0x32 => Some(0xC0), // `
        0x33 => Some(0x08), // Delete (backspace)
        0x35 => Some(0x1B), // Escape
        0x4C => Some(0x0D), // keypad Enter
        0x52..=0x59 => Some(0x60 + (code - 0x52) as u32), // keypad 0-7
        0x5B => Some(0x68),                              // keypad 8
        0x5C => Some(0x69),                              // keypad 9
        0x60 => Some(0x74),                              // F5
        0x61 => Some(0x75),                              // F6
        0x62 => Some(0x76),                              // F7
        0x63 => Some(0x72),                              // F3
        0x64 => Some(0x77),                              // F8
        0x65 => Some(0x78),                              // F9
        0x67 => Some(0x7A),                              // F11
        0x69 => Some(0x7C),                              // F13
        0x6A => Some(0x7F),                              // F16
        0x6B => Some(0x7D),                              // F14
        0x6D => Some(0x79),                              // F10
        0x6F => Some(0x7B),                              // F12
        0x71 => Some(0x7E),                              // F15
        0x72 => Some(0x2D),                              // Help, where Insert is
        0x73 => Some(0x24),                              // Home
        0x74 => Some(0x21),                              // Page Up
        0x75 => Some(0x2E),                              // forward Delete
        0x76 => Some(0x73),                              // F4
        0x77 => Some(0x23),                              // End
        0x78 => Some(0x71),                              // F2
        0x79 => Some(0x22),                              // Page Down
        0x7A => Some(0x70),                              // F1
        0x7B => Some(0x25),                              // Left
        0x7C => Some(0x27),                              // Right
        0x7D => Some(0x28),                              // Down
        0x7E => Some(0x26),                              // Up
        0x40 => Some(0x80),                              // F17
        0x4F => Some(0x81),                              // F18
        0x50 => Some(0x82),                              // F19
        0x5A => Some(0x83),                              // F20
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::parse_chord;

    /// The key code a chord's key maps from.
    fn code_for(chord: &str) -> Option<u16> {
        let (_, want) = parse_chord(chord).ok()?;
        (0u16..0x80).find(|c| vk(*c) == Some(want))
    }

    #[test]
    fn every_default_keybind_has_a_key() {
        let cfg = crate::config::Config::default();
        for chord in cfg.keybinds.keys() {
            assert!(code_for(chord).is_some(), "no macOS key for {chord}");
        }
    }

    #[test]
    fn named_keys() {
        for (name, code) in [("super+a", 0x00), ("super+1", 0x12), ("super+0", 0x1D), ("super+left", 0x7B), ("super+space", 0x31), ("super+period", 0x2F), ("super+comma", 0x2B), ("super+slash", 0x2C), ("super+f1", 0x7A), ("super+f12", 0x6F), ("super+return", 0x24)] {
            assert_eq!(code_for(name), Some(code), "{name}");
        }
    }

    #[test]
    fn no_two_keys_share_a_code_except_enter() {
        let mut seen = std::collections::HashMap::new();
        for c in 0u16..0x80 {
            if let Some(v) = vk(c)
                && let Some(prev) = seen.insert(v, c)
            {
                assert_eq!((prev, c, v), (0x24, 0x4C, 0x0D), "{prev:#x} and {c:#x} both map to {v:#x}");
            }
        }
    }

    #[test]
    fn command_is_super() {
        assert_eq!(mods(0), 0);
        assert_eq!(mods(kCGEventFlagMaskCommand), MOD_SUPER);
        assert_eq!(mods(kCGEventFlagMaskAlternate), MOD_ALT);
        assert_eq!(mods(kCGEventFlagMaskCommand | kCGEventFlagMaskShift | kCGEventFlagMaskControl), MOD_SUPER | MOD_SHIFT | MOD_CTRL);
        // Caps Lock and the other device flags don't count.
        assert_eq!(mods(0x0001_0000 | 0x100), 0);
    }
}
