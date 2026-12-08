//! System fonts used as fallbacks by the egui apps (emoji, symbols, CJK, icons).
//!
//! egui can't draw bitmap-color emoji fonts (Noto Color Emoji), so the
//! monochrome Noto Emoji is used for emoji.

use std::path::PathBuf;

fn fc_list(pattern: &str) -> Vec<String> {
    std::process::Command::new("fc-list")
        .args(["-f", "%{file}\n", pattern])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).lines().map(|l| l.trim().to_string()).filter(|l| !l.is_empty()).collect())
        .unwrap_or_default()
}

/// Pick a font file for `family`, skipping color-bitmap fonts; prefer `prefer` in the file name.
fn pick(family: &str, prefer: &[&str]) -> Option<PathBuf> {
    let mut files: Vec<String> = fc_list(family).into_iter().filter(|f| !f.contains("Color") && (f.ends_with(".ttf") || f.ends_with(".otf"))).collect();
    files.sort();
    files.dedup();
    prefer
        .iter()
        .find_map(|p| files.iter().find(|f| f.contains(p)))
        .or_else(|| files.first())
        .map(PathBuf::from)
}

/// (name, file) pairs, most important first. Only fonts that are installed.
pub fn fallbacks() -> Vec<(&'static str, PathBuf)> {
    let mut v = vec![];
    for (name, family, prefer) in [
        ("sym2", "Noto Sans Symbols 2", &["Regular"][..]),
        ("sym", "Noto Sans Symbols", &["-Regular"][..]),
        ("emoji", "Noto Emoji", &["NotoEmoji-Regular", "Regular", "Variable"][..]),
        ("nerd", "Symbols Nerd Font", &["Regular"][..]),
        ("cjk", "Noto Sans CJK SC", &["Regular"][..]),
        ("cjk2", "WenQuanYi Zen Hei", &[][..]),
        ("cjk3", "Droid Sans Fallback", &[][..]),
    ] {
        if let Some(p) = pick(family, prefer) {
            if !v.iter().any(|(_, q): &(&str, PathBuf)| *q == p) {
                v.push((name, p));
            }
        }
    }
    v
}
