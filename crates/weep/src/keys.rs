//! egui keys → Chromium (Windows virtual-key codes, as CEF expects).

use egui::Key;

pub const SHIFT: u32 = 1 << 1;
pub const CTRL: u32 = 1 << 2;
pub const ALT: u32 = 1 << 3;
pub const LEFT_MOUSE: u32 = 1 << 4;
pub const MIDDLE_MOUSE: u32 = 1 << 5;
pub const RIGHT_MOUSE: u32 = 1 << 6;
pub const COMMAND: u32 = 1 << 7;

pub fn mods(m: &egui::Modifiers) -> u32 {
    let mut f = 0;
    if m.shift {
        f |= SHIFT;
    }
    if m.ctrl {
        f |= CTRL;
    }
    if m.alt {
        f |= ALT;
    }
    if m.mac_cmd {
        f |= COMMAND;
    }
    f
}

pub fn vk(k: Key) -> Option<i32> {
    use Key::*;
    Some(match k {
        ArrowLeft => 37,
        ArrowUp => 38,
        ArrowRight => 39,
        ArrowDown => 40,
        Escape => 27,
        Tab => 9,
        Backspace => 8,
        Enter => 13,
        Space => 32,
        Insert => 45,
        Delete => 46,
        Home => 36,
        End => 35,
        PageUp => 33,
        PageDown => 34,
        Minus => 189,
        Plus | Equals => 187,
        Comma => 188,
        Period => 190,
        Slash => 191,
        Semicolon => 186,
        Backtick => 192,
        OpenBracket => 219,
        Backslash => 220,
        CloseBracket => 221,
        Quote => 222,
        Num0 => 48,
        Num1 => 49,
        Num2 => 50,
        Num3 => 51,
        Num4 => 52,
        Num5 => 53,
        Num6 => 54,
        Num7 => 55,
        Num8 => 56,
        Num9 => 57,
        A => 65,
        B => 66,
        C => 67,
        D => 68,
        E => 69,
        F => 70,
        G => 71,
        H => 72,
        I => 73,
        J => 74,
        K => 75,
        L => 76,
        M => 77,
        N => 78,
        O => 79,
        P => 80,
        Q => 81,
        R => 82,
        S => 83,
        T => 84,
        U => 85,
        V => 86,
        W => 87,
        X => 88,
        Y => 89,
        Z => 90,
        F1 => 112,
        F2 => 113,
        F3 => 114,
        F4 => 115,
        F5 => 116,
        F6 => 117,
        F7 => 118,
        F8 => 119,
        F9 => 120,
        F10 => 121,
        F11 => 122,
        F12 => 123,
        _ => return None,
    })
}
