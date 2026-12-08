//! Key presses → bytes for the pty (xterm conventions).
//!
//! Printable text arrives separately as `egui::Event::Text`; this only handles
//! keys that produce control sequences, and Ctrl/Alt combinations (which egui
//! does not turn into text).

use egui::{Key, Modifiers};

/// The terminal modes that change what keys send.
#[derive(Clone, Copy, Default, Debug)]
pub struct Modes {
    /// DECCKM: arrows send ESC O x instead of ESC [ x
    pub app_cursor: bool,
}

/// xterm modifier parameter: 1 + shift + 2·alt + 4·ctrl
fn mod_param(m: Modifiers) -> u8 {
    1 + m.shift as u8 + 2 * m.alt as u8 + 4 * m.ctrl as u8
}

fn has_mods(m: Modifiers) -> bool {
    m.shift || m.alt || m.ctrl
}

/// CSI sequences like ESC [ A / ESC [ 1;5A / ESC O A
fn cursor_key(letter: char, m: Modifiers, modes: Modes) -> Vec<u8> {
    if has_mods(m) {
        format!("\x1b[1;{}{letter}", mod_param(m)).into_bytes()
    } else if modes.app_cursor {
        format!("\x1bO{letter}").into_bytes()
    } else {
        format!("\x1b[{letter}").into_bytes()
    }
}

/// ESC [ n ~ / ESC [ n;m ~
fn tilde_key(n: u8, m: Modifiers) -> Vec<u8> {
    if has_mods(m) {
        format!("\x1b[{n};{}~", mod_param(m)).into_bytes()
    } else {
        format!("\x1b[{n}~").into_bytes()
    }
}

/// F1–F4 are SS3 P..S, F5+ are tilde keys
fn f_key(n: u8, m: Modifiers) -> Vec<u8> {
    match n {
        1..=4 => {
            let c = (b'P' + n - 1) as char;
            if has_mods(m) {
                format!("\x1b[1;{}{c}", mod_param(m)).into_bytes()
            } else {
                format!("\x1bO{c}").into_bytes()
            }
        }
        _ => {
            let code = match n {
                5 => 15,
                6 => 17,
                7 => 18,
                8 => 19,
                9 => 20,
                10 => 21,
                11 => 23,
                12 => 24,
                _ => return vec![],
            };
            tilde_key(code, m)
        }
    }
}

/// The character a letter/digit/punctuation key stands for (unshifted, US layout).
fn key_char(k: Key) -> Option<char> {
    use Key::*;
    Some(match k {
        A => 'a', B => 'b', C => 'c', D => 'd', E => 'e', F => 'f', G => 'g', H => 'h', I => 'i', J => 'j', K => 'k', L => 'l', M => 'm',
        N => 'n', O => 'o', P => 'p', Q => 'q', R => 'r', S => 's', T => 't', U => 'u', V => 'v', W => 'w', X => 'x', Y => 'y', Z => 'z',
        Num0 => '0', Num1 => '1', Num2 => '2', Num3 => '3', Num4 => '4', Num5 => '5', Num6 => '6', Num7 => '7', Num8 => '8', Num9 => '9',
        Space => ' ',
        Minus => '-',
        Equals => '=',
        OpenBracket => '[',
        CloseBracket => ']',
        Backslash => '\\',
        Semicolon => ';',
        Quote => '\'',
        Comma => ',',
        Period => '.',
        Slash => '/',
        Backtick => '`',
        _ => return None,
    })
}

/// Ctrl+<char> as a C0 control byte.
fn ctrl_byte(c: char) -> Option<u8> {
    Some(match c {
        'a'..='z' => c as u8 - b'a' + 1,
        '@' | ' ' | '2' => 0,
        '[' | '3' => 0x1b,
        '\\' | '4' => 0x1c,
        ']' | '5' => 0x1d,
        '^' | '6' => 0x1e,
        '_' | '-' | '7' | '/' => 0x1f,
        '8' | '?' => 0x7f,
        _ => return None,
    })
}

/// Bytes for a key press, or None if it should come through as text
/// (or isn't something the terminal sends).
pub fn key_bytes(key: Key, m: Modifiers, modes: Modes) -> Option<Vec<u8>> {
    let alt_prefix = |mut v: Vec<u8>| {
        if m.alt {
            v.insert(0, 0x1b);
        }
        v
    };
    Some(match key {
        Key::Enter => alt_prefix(vec![b'\r']),
        Key::Tab if m.shift => b"\x1b[Z".to_vec(),
        Key::Tab => alt_prefix(vec![b'\t']),
        Key::Backspace if m.ctrl => alt_prefix(vec![0x08]),
        Key::Backspace => alt_prefix(vec![0x7f]),
        Key::Escape => alt_prefix(vec![0x1b]),
        Key::ArrowUp => cursor_key('A', m, modes),
        Key::ArrowDown => cursor_key('B', m, modes),
        Key::ArrowRight => cursor_key('C', m, modes),
        Key::ArrowLeft => cursor_key('D', m, modes),
        Key::Home => cursor_key('H', m, modes),
        Key::End => cursor_key('F', m, modes),
        Key::Insert => tilde_key(2, m),
        Key::Delete => tilde_key(3, m),
        Key::PageUp => tilde_key(5, m),
        Key::PageDown => tilde_key(6, m),
        Key::F1 => f_key(1, m),
        Key::F2 => f_key(2, m),
        Key::F3 => f_key(3, m),
        Key::F4 => f_key(4, m),
        Key::F5 => f_key(5, m),
        Key::F6 => f_key(6, m),
        Key::F7 => f_key(7, m),
        Key::F8 => f_key(8, m),
        Key::F9 => f_key(9, m),
        Key::F10 => f_key(10, m),
        Key::F11 => f_key(11, m),
        Key::F12 => f_key(12, m),
        k => {
            // Ctrl / Alt + a character key (plain text comes as Event::Text)
            let c = key_char(k)?;
            if m.ctrl {
                let c = if m.shift && c == '/' { '?' } else { c };
                let b = ctrl_byte(c)?;
                alt_prefix(vec![b])
            } else if m.alt {
                let c = if m.shift { shifted(c) } else { c };
                let mut v = vec![0x1b];
                let mut buf = [0u8; 4];
                v.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
                v
            } else {
                return None;
            }
        }
    })
}

/// US-layout shift, for Alt+Shift+key
fn shifted(c: char) -> char {
    match c {
        'a'..='z' => c.to_ascii_uppercase(),
        '1' => '!',
        '2' => '@',
        '3' => '#',
        '4' => '$',
        '5' => '%',
        '6' => '^',
        '7' => '&',
        '8' => '*',
        '9' => '(',
        '0' => ')',
        '-' => '_',
        '=' => '+',
        '[' => '{',
        ']' => '}',
        '\\' => '|',
        ';' => ':',
        '\'' => '"',
        ',' => '<',
        '.' => '>',
        '/' => '?',
        '`' => '~',
        c => c,
    }
}

/// Does this key press also produce an `Event::Text` we must ignore?
/// (egui sends text for Alt+letter on Linux, but not for Ctrl.)
pub fn swallows_text(key: Key, m: Modifiers) -> bool {
    m.alt && !m.ctrl && key_char(key).is_some()
}

/// Wrap pasted text for the shell: bracketed paste if the app asked for it,
/// and newlines as carriage returns.
pub fn paste_bytes(text: &str, bracketed: bool) -> Vec<u8> {
    let t = text.replace("\r\n", "\r").replace('\n', "\r");
    if bracketed {
        // never let pasted text end the paste early
        let t = t.replace("\x1b[201~", "");
        format!("\x1b[200~{t}\x1b[201~").into_bytes()
    } else {
        t.into_bytes()
    }
}

/// SGR mouse report: ESC [ < b ; x ; y M (press) / m (release); x, y 1-based.
pub fn sgr_mouse(button: u8, col: usize, line: usize, pressed: bool, m: Modifiers) -> Vec<u8> {
    let b = button + if m.shift { 4 } else { 0 } + if m.alt { 8 } else { 0 } + if m.ctrl { 16 } else { 0 };
    format!("\x1b[<{b};{};{}{}", col + 1, line + 1, if pressed { 'M' } else { 'm' }).into_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    const NONE: Modifiers = Modifiers::NONE;
    fn ctrl() -> Modifiers {
        Modifiers { ctrl: true, command: true, ..Default::default() }
    }
    fn alt() -> Modifiers {
        Modifiers { alt: true, ..Default::default() }
    }
    fn shift() -> Modifiers {
        Modifiers { shift: true, ..Default::default() }
    }
    fn kb(k: Key, m: Modifiers) -> Vec<u8> {
        key_bytes(k, m, Modes::default()).unwrap_or_default()
    }

    #[test]
    fn basics() {
        assert_eq!(kb(Key::Enter, NONE), b"\r");
        assert_eq!(kb(Key::Backspace, NONE), b"\x7f");
        assert_eq!(kb(Key::Backspace, ctrl()), b"\x08");
        assert_eq!(kb(Key::Tab, NONE), b"\t");
        assert_eq!(kb(Key::Tab, shift()), b"\x1b[Z");
        assert_eq!(kb(Key::Escape, NONE), b"\x1b");
    }

    #[test]
    fn plain_letters_are_text_not_keys() {
        assert_eq!(key_bytes(Key::A, NONE, Modes::default()), None);
        assert_eq!(key_bytes(Key::A, shift(), Modes::default()), None);
    }

    #[test]
    fn ctrl_combos() {
        assert_eq!(kb(Key::C, ctrl()), [3]);
        assert_eq!(kb(Key::D, ctrl()), [4]);
        assert_eq!(kb(Key::Z, ctrl()), [26]);
        assert_eq!(kb(Key::OpenBracket, ctrl()), [0x1b]);
        assert_eq!(kb(Key::Space, ctrl()), [0]);
        assert_eq!(kb(Key::Backslash, ctrl()), [0x1c]);
    }

    #[test]
    fn alt_combos() {
        assert_eq!(kb(Key::B, alt()), b"\x1bb");
        assert_eq!(kb(Key::B, Modifiers { alt: true, shift: true, ..Default::default() }), b"\x1bB");
        assert_eq!(kb(Key::Period, alt()), b"\x1b.");
        assert_eq!(kb(Key::Backspace, alt()), b"\x1b\x7f");
        assert!(swallows_text(Key::B, alt()));
        assert!(!swallows_text(Key::B, NONE));
    }

    #[test]
    fn arrows_follow_cursor_mode() {
        assert_eq!(kb(Key::ArrowUp, NONE), b"\x1b[A");
        let app = Modes { app_cursor: true, ..Default::default() };
        assert_eq!(key_bytes(Key::ArrowUp, NONE, app).unwrap(), b"\x1bOA");
        assert_eq!(kb(Key::ArrowRight, ctrl()), b"\x1b[1;5C");
        assert_eq!(kb(Key::ArrowLeft, Modifiers { alt: true, ..Default::default() }), b"\x1b[1;3D");
        // modifiers win over app mode
        assert_eq!(key_bytes(Key::ArrowUp, shift(), app).unwrap(), b"\x1b[1;2A");
    }

    #[test]
    fn editing_and_function_keys() {
        assert_eq!(kb(Key::Delete, NONE), b"\x1b[3~");
        assert_eq!(kb(Key::PageUp, NONE), b"\x1b[5~");
        assert_eq!(kb(Key::Delete, ctrl()), b"\x1b[3;5~");
        assert_eq!(kb(Key::F1, NONE), b"\x1bOP");
        assert_eq!(kb(Key::F5, NONE), b"\x1b[15~");
        assert_eq!(kb(Key::F12, shift()), b"\x1b[24;2~");
        assert_eq!(kb(Key::Home, NONE), b"\x1b[H");
    }

    #[test]
    fn paste() {
        assert_eq!(paste_bytes("a\nb", false), b"a\rb");
        assert_eq!(paste_bytes("x", true), b"\x1b[200~x\x1b[201~");
        assert_eq!(paste_bytes("evil\x1b[201~rm", true), b"\x1b[200~evilrm\x1b[201~");
    }

    #[test]
    fn mouse() {
        assert_eq!(sgr_mouse(0, 0, 0, true, NONE), b"\x1b[<0;1;1M");
        assert_eq!(sgr_mouse(64, 9, 4, true, NONE), b"\x1b[<64;10;5M");
        assert_eq!(sgr_mouse(2, 1, 1, false, ctrl()), b"\x1b[<18;2;2m");
    }
}
