//! Color schemes. "crywm" follows the crywm theme (background + accent).

use alacritty_terminal::vte::ansi::{Color, NamedColor};
use egui::Color32;

#[derive(Clone)]
pub struct Palette {
    pub fg: Color32,
    pub bg: Color32,
    pub cursor: Color32,
    pub selection: Color32,
    pub ansi: [Color32; 16],
}

fn hex(s: &str) -> Color32 {
    let h = s.trim().trim_start_matches('#');
    let p = |i: usize| u8::from_str_radix(h.get(i..i + 2).unwrap_or("ff"), 16).unwrap_or(255);
    Color32::from_rgb(p(0), p(2), p(4))
}

fn ansi(list: [&str; 16]) -> [Color32; 16] {
    list.map(hex)
}

pub fn load(name: &str) -> Palette {
    let crywm = cry_common::config::Config::load().unwrap_or_default();
    let accent = hex(&crywm.look.active);
    let (fg, bg, colors) = match name {
        "tokyonight" => ("#c0caf5", "#1a1b26", [
            "#15161e", "#f7768e", "#9ece6a", "#e0af68", "#7aa2f7", "#bb9af7", "#7dcfff", "#a9b1d6",
            "#414868", "#ff899d", "#9fe044", "#faba4a", "#8db0ff", "#c7a9ff", "#a4daff", "#c0caf5",
        ]),
        "catppuccin" => ("#cdd6f4", "#1e1e2e", [
            "#45475a", "#f38ba8", "#a6e3a1", "#f9e2af", "#89b4fa", "#f5c2e7", "#94e2d5", "#bac2de",
            "#585b70", "#f38ba8", "#a6e3a1", "#f9e2af", "#89b4fa", "#f5c2e7", "#94e2d5", "#a6adc8",
        ]),
        "gruvbox" => ("#ebdbb2", "#282828", [
            "#282828", "#cc241d", "#98971a", "#d79921", "#458588", "#b16286", "#689d6a", "#a89984",
            "#928374", "#fb4934", "#b8bb26", "#fabd2f", "#83a598", "#d3869b", "#8ec07c", "#ebdbb2",
        ]),
        "nord" => ("#d8dee9", "#2e3440", [
            "#3b4252", "#bf616a", "#a3be8c", "#ebcb8b", "#81a1c1", "#b48ead", "#88c0d0", "#e5e9f0",
            "#4c566a", "#bf616a", "#a3be8c", "#ebcb8b", "#81a1c1", "#b48ead", "#8fbcbb", "#eceff4",
        ]),
        "dracula" => ("#f8f8f2", "#282a36", [
            "#21222c", "#ff5555", "#50fa7b", "#f1fa8c", "#bd93f9", "#ff79c6", "#8be9fd", "#f8f8f2",
            "#6272a4", "#ff6e6e", "#69ff94", "#ffffa5", "#d6acff", "#ff92df", "#a4ffff", "#ffffff",
        ]),
        "rosepine" => ("#e0def4", "#191724", [
            "#26233a", "#eb6f92", "#31748f", "#f6c177", "#9ccfd8", "#c4a7e7", "#ebbcba", "#e0def4",
            "#6e6a86", "#eb6f92", "#31748f", "#f6c177", "#9ccfd8", "#c4a7e7", "#ebbcba", "#e0def4",
        ]),
        // crywm night: neutral, slightly cool, accent from your crywm theme
        _ => {
            let bg = crywm.look.background.clone();
            let bg = if bg.trim().is_empty() { "#0e0e12".to_string() } else { bg };
            let bgc = hex(&bg);
            // keep text readable even if the wallpaper-ish background is light
            let fg = if (bgc.r() as u32 + bgc.g() as u32 + bgc.b() as u32) > 384 { "#16161c" } else { "#d6d8e0" };
            let colors = [
                "#22222b", "#ff6b81", "#7ee787", "#f2cc60", "#6cb6ff", "#d2a8ff", "#56d4dd", "#c9d1d9",
                "#5a5a6b", "#ff8597", "#a2f5a9", "#ffdf80", "#91cbff", "#e2c5ff", "#7ee4ec", "#f0f3f6",
            ];
            return Palette { fg: hex(fg), bg: bgc, cursor: accent, selection: accent.gamma_multiply(0.35), ansi: ansi(colors) };
        }
    };
    Palette { fg: hex(fg), bg: hex(bg), cursor: accent, selection: accent.gamma_multiply(0.35), ansi: ansi(colors) }
}

/// xterm 256-color index → RGB (0..15 from the palette)
pub fn indexed(p: &Palette, i: u8) -> Color32 {
    match i {
        0..=15 => p.ansi[i as usize],
        16..=231 => {
            let i = i - 16;
            let v = |c: u8| if c == 0 { 0 } else { 55 + c * 40 };
            Color32::from_rgb(v(i / 36), v((i / 6) % 6), v(i % 6))
        }
        _ => {
            let g = 8 + (i - 232) * 10;
            Color32::from_rgb(g, g, g)
        }
    }
}

fn dim(c: Color32) -> Color32 {
    Color32::from_rgb((c.r() as f32 * 0.66) as u8, (c.g() as f32 * 0.66) as u8, (c.b() as f32 * 0.66) as u8)
}

/// Resolve a cell color. `overrides` are colors the app set with OSC 4/10/11.
pub fn resolve(p: &Palette, c: Color, overrides: &alacritty_terminal::term::color::Colors) -> Color32 {
    let ov = |i: usize| overrides[i].map(|rgb| Color32::from_rgb(rgb.r, rgb.g, rgb.b));
    match c {
        Color::Spec(rgb) => Color32::from_rgb(rgb.r, rgb.g, rgb.b),
        Color::Indexed(i) => ov(i as usize).unwrap_or_else(|| indexed(p, i)),
        Color::Named(n) => {
            let i = n as usize;
            if let Some(c) = ov(i) {
                return c;
            }
            match n {
                NamedColor::Foreground | NamedColor::BrightForeground => p.fg,
                NamedColor::Background => p.bg,
                NamedColor::Cursor => p.cursor,
                NamedColor::DimForeground => dim(p.fg),
                NamedColor::DimBlack
                | NamedColor::DimRed
                | NamedColor::DimGreen
                | NamedColor::DimYellow
                | NamedColor::DimBlue
                | NamedColor::DimMagenta
                | NamedColor::DimCyan
                | NamedColor::DimWhite => dim(p.ansi[i - NamedColor::DimBlack as usize]),
                _ if i < 16 => p.ansi[i],
                _ => p.fg,
            }
        }
    }
}
