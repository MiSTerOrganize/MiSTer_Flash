//! Keyboard keys: PS/2 code -> Flash key, and the names the controls page uses.

use ruffle_core::events::{
    KeyDescriptor, KeyLocation, LogicalKey as L, NamedKey as N, PhysicalKey as P, TextControlCode as T,
};

pub struct Key {
    pub name: &'static str,
    /// PS/2 set 2 code, 0x100 added for the extended ones.
    code: u16,
    physical: P,
    kind: Kind,
}

enum Kind {
    /// What it types without and with Shift.
    Char(char, char),
    Named(N, KeyLocation),
    /// A number pad key that types.
    Pad(char),
}
use Kind::{Char, Named, Pad};
use KeyLocation::{Left, Numpad, Right, Standard};

macro_rules! keys { ($($name:literal $code:literal $physical:ident $kind:expr;)*) => {
    pub const KEYS: &[Key] = &[$(Key { name: $name, code: $code, physical: P::$physical, kind: $kind }),*];
} }

// The first ones are the ones games use most: the controls page steps through
// the table in this order.
keys! {
    "Space" 0x29 Space Char(' ', ' ');
    "Enter" 0x5A Enter Named(N::Enter, Standard);
    "Ctrl" 0x14 ControlLeft Named(N::Control, Left);
    "Shift" 0x12 ShiftLeft Named(N::Shift, Left);
    "Up" 0x175 ArrowUp Named(N::ArrowUp, Standard);
    "Down" 0x172 ArrowDown Named(N::ArrowDown, Standard);
    "Left" 0x16B ArrowLeft Named(N::ArrowLeft, Standard);
    "Right" 0x174 ArrowRight Named(N::ArrowRight, Standard);
    "A" 0x1C KeyA Char('a', 'A');
    "B" 0x32 KeyB Char('b', 'B');
    "C" 0x21 KeyC Char('c', 'C');
    "D" 0x23 KeyD Char('d', 'D');
    "E" 0x24 KeyE Char('e', 'E');
    "F" 0x2B KeyF Char('f', 'F');
    "G" 0x34 KeyG Char('g', 'G');
    "H" 0x33 KeyH Char('h', 'H');
    "I" 0x43 KeyI Char('i', 'I');
    "J" 0x3B KeyJ Char('j', 'J');
    "K" 0x42 KeyK Char('k', 'K');
    "L" 0x4B KeyL Char('l', 'L');
    "M" 0x3A KeyM Char('m', 'M');
    "N" 0x31 KeyN Char('n', 'N');
    "O" 0x44 KeyO Char('o', 'O');
    "P" 0x4D KeyP Char('p', 'P');
    "Q" 0x15 KeyQ Char('q', 'Q');
    "R" 0x2D KeyR Char('r', 'R');
    "S" 0x1B KeyS Char('s', 'S');
    "T" 0x2C KeyT Char('t', 'T');
    "U" 0x3C KeyU Char('u', 'U');
    "V" 0x2A KeyV Char('v', 'V');
    "W" 0x1D KeyW Char('w', 'W');
    "X" 0x22 KeyX Char('x', 'X');
    "Y" 0x35 KeyY Char('y', 'Y');
    "Z" 0x1A KeyZ Char('z', 'Z');
    "0" 0x45 Digit0 Char('0', ')');
    "1" 0x16 Digit1 Char('1', '!');
    "2" 0x1E Digit2 Char('2', '@');
    "3" 0x26 Digit3 Char('3', '#');
    "4" 0x25 Digit4 Char('4', '$');
    "5" 0x2E Digit5 Char('5', '%');
    "6" 0x36 Digit6 Char('6', '^');
    "7" 0x3D Digit7 Char('7', '&');
    "8" 0x3E Digit8 Char('8', '*');
    "9" 0x46 Digit9 Char('9', '(');
    "Esc" 0x76 Escape Named(N::Escape, Standard);
    "Tab" 0x0D Tab Named(N::Tab, Standard);
    "Backspace" 0x66 Backspace Named(N::Backspace, Standard);
    "Delete" 0x171 Delete Named(N::Delete, Standard);
    "Insert" 0x170 Insert Named(N::Insert, Standard);
    "Home" 0x16C Home Named(N::Home, Standard);
    "End" 0x169 End Named(N::End, Standard);
    "Page Up" 0x17D PageUp Named(N::PageUp, Standard);
    "Page Down" 0x17A PageDown Named(N::PageDown, Standard);
    "Comma" 0x41 Comma Char(',', '<');
    "Period" 0x49 Period Char('.', '>');
    "Slash" 0x4A Slash Char('/', '?');
    "Semicolon" 0x4C Semicolon Char(';', ':');
    "Quote" 0x52 Quote Char('\'', '"');
    "Left Bracket" 0x54 BracketLeft Char('[', '{');
    "Right Bracket" 0x5B BracketRight Char(']', '}');
    "Backslash" 0x5D Backslash Char('\\', '|');
    "Minus" 0x4E Minus Char('-', '_');
    "Equals" 0x55 Equal Char('=', '+');
    "Tilde" 0x0E Backquote Char('`', '~');
    "Pad 0" 0x70 Numpad0 Pad('0');
    "Pad 1" 0x69 Numpad1 Pad('1');
    "Pad 2" 0x72 Numpad2 Pad('2');
    "Pad 3" 0x7A Numpad3 Pad('3');
    "Pad 4" 0x6B Numpad4 Pad('4');
    "Pad 5" 0x73 Numpad5 Pad('5');
    "Pad 6" 0x74 Numpad6 Pad('6');
    "Pad 7" 0x6C Numpad7 Pad('7');
    "Pad 8" 0x75 Numpad8 Pad('8');
    "Pad 9" 0x7D Numpad9 Pad('9');
    "Pad Plus" 0x79 NumpadAdd Pad('+');
    "Pad Minus" 0x7B NumpadSubtract Pad('-');
    "Pad Times" 0x7C NumpadMultiply Pad('*');
    "Pad Slash" 0x14A NumpadDivide Pad('/');
    "Pad Period" 0x71 NumpadDecimal Pad('.');
    "Pad Enter" 0x15A NumpadEnter Named(N::Enter, Numpad);
    "Right Ctrl" 0x114 ControlRight Named(N::Control, Right);
    "Right Shift" 0x59 ShiftRight Named(N::Shift, Right);
    "Alt" 0x11 AltLeft Named(N::Alt, Left);
    "Caps Lock" 0x58 CapsLock Named(N::CapsLock, Standard);
    "F1" 0x05 F1 Named(N::F1, Standard);
    "F2" 0x06 F2 Named(N::F2, Standard);
    "F3" 0x04 F3 Named(N::F3, Standard);
    "F4" 0x0C F4 Named(N::F4, Standard);
    "F5" 0x03 F5 Named(N::F5, Standard);
    "F6" 0x0B F6 Named(N::F6, Standard);
    "F7" 0x83 F7 Named(N::F7, Standard);
    "F8" 0x0A F8 Named(N::F8, Standard);
    "F9" 0x01 F9 Named(N::F9, Standard);
    "F10" 0x09 F10 Named(N::F10, Standard);
}

pub fn by_code(code: u16) -> Option<u8> {
    KEYS.iter().position(|k| k.code == code).map(|i| i as u8)
}

pub fn by_name(name: &str) -> Option<u8> {
    KEYS.iter().position(|k| k.name == name).map(|i| i as u8)
}

pub fn descriptor(key: u8, shift: bool) -> KeyDescriptor {
    let key = &KEYS[usize::from(key)];
    let (logical_key, key_location) = match key.kind {
        Char(plain, shifted) => (L::Character(if shift { shifted } else { plain }), Standard),
        Pad(c) => (L::Character(c), Numpad),
        Named(n, location) => (L::Named(n), location),
    };
    KeyDescriptor { physical_key: key.physical, logical_key, key_location }
}

/// A key as a web browser tells a page about it: its name and its old number.
pub fn for_browser(key: &KeyDescriptor) -> Option<(String, u16)> {
    let name = KEYS.iter().find(|k| k.physical == key.physical_key)?.name;
    let code = match (name, name.as_bytes()) {
        (_, [c @ (b'A'..=b'Z' | b'0'..=b'9')]) => u16::from(*c),
        (_, [b'P', b'a', b'd', b' ', c @ b'0'..=b'9']) => u16::from(*c) + 48,
        (_, [b'F', n @ ..]) if !n.is_empty() => 111 + std::str::from_utf8(n).ok()?.parse::<u16>().ok()?,
        ("Space", _) => 32,
        ("Enter" | "Pad Enter", _) => 13,
        ("Ctrl" | "Right Ctrl", _) => 17,
        ("Shift" | "Right Shift", _) => 16,
        ("Alt", _) => 18,
        ("Caps Lock", _) => 20,
        ("Left", _) => 37,
        ("Up", _) => 38,
        ("Right", _) => 39,
        ("Down", _) => 40,
        ("Esc", _) => 27,
        ("Tab", _) => 9,
        ("Backspace", _) => 8,
        ("Delete", _) => 46,
        ("Insert", _) => 45,
        ("Home", _) => 36,
        ("End", _) => 35,
        ("Page Up", _) => 33,
        ("Page Down", _) => 34,
        ("Comma", _) => 188,
        ("Period", _) => 190,
        ("Slash", _) => 191,
        ("Semicolon", _) => 186,
        ("Quote", _) => 222,
        ("Left Bracket", _) => 219,
        ("Right Bracket", _) => 221,
        ("Backslash", _) => 220,
        ("Minus", _) => 189,
        ("Equals", _) => 187,
        ("Tilde", _) => 192,
        ("Pad Plus", _) => 107,
        ("Pad Minus", _) => 109,
        ("Pad Times", _) => 106,
        ("Pad Slash", _) => 111,
        ("Pad Period", _) => 110,
        _ => return None,
    };
    let text = match key.logical_key {
        L::Character(c) => c.to_string(),
        _ => match name {
            "Left" | "Right" | "Up" | "Down" => format!("Arrow{name}"),
            "Ctrl" | "Right Ctrl" => "Control".into(),
            "Right Shift" => "Shift".into(),
            "Pad Enter" => "Enter".into(),
            "Esc" => "Escape".into(),
            other => other.replace(' ', ""),
        },
    };
    Some((text, code))
}

/// The character a key types into a text field.
pub fn typed(key: u8, shift: bool) -> Option<char> {
    match KEYS[usize::from(key)].kind {
        Char(plain, shifted) => Some(if shift { shifted } else { plain }),
        Pad(c) => Some(c),
        Named(..) => None,
    }
}

/// The editing command a key gives in a text field.
pub fn control(key: u8, shift: bool, ctrl: bool) -> Option<T> {
    Some(match (KEYS[usize::from(key)].name, ctrl, shift) {
        ("Enter" | "Pad Enter", ..) => T::Enter,
        ("Backspace", false, _) => T::Backspace,
        ("Backspace", true, _) => T::BackspaceWord,
        ("Delete", false, _) => T::Delete,
        ("Delete", true, _) => T::DeleteWord,
        ("A", true, _) => T::SelectAll,
        ("C", true, _) => T::Copy,
        ("V", true, _) => T::Paste,
        ("X", true, _) => T::Cut,
        ("Left", false, false) => T::MoveLeft,
        ("Left", false, true) => T::SelectLeft,
        ("Left", true, false) => T::MoveLeftWord,
        ("Left", true, true) => T::SelectLeftWord,
        ("Right", false, false) => T::MoveRight,
        ("Right", false, true) => T::SelectRight,
        ("Right", true, false) => T::MoveRightWord,
        ("Right", true, true) => T::SelectRightWord,
        ("Home", false, false) => T::MoveLeftLine,
        ("Home", false, true) => T::SelectLeftLine,
        ("Home", true, false) => T::MoveLeftDocument,
        ("Home", true, true) => T::SelectLeftDocument,
        ("End", false, false) => T::MoveRightLine,
        ("End", false, true) => T::SelectRightLine,
        ("End", true, false) => T::MoveRightDocument,
        ("End", true, true) => T::SelectRightDocument,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_key_is_its_own() {
        for (i, k) in KEYS.iter().enumerate() {
            assert_eq!(by_code(k.code), Some(i as u8), "{}", k.name);
            assert_eq!(by_name(k.name), Some(i as u8), "{}", k.name);
        }
    }
}
