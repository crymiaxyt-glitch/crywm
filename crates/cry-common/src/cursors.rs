//! Cursor themes: a curated list of packs from GitHub releases, a safe
//! installer into `~/.local/share/icons`, and discovery of installed themes.

use std::{
    path::{Path, PathBuf},
    process::Command,
};

pub struct Pack {
    pub id: &'static str,
    pub name: &'static str,
    pub desc: &'static str,
    pub url: &'static str,
}

pub const PACKS: &[Pack] = &[
    Pack { id: "bibata-modern-classic", name: "Bibata Modern Classic", desc: "rounded, black", url: "https://github.com/ful1e5/Bibata_Cursor/releases/download/v2.0.7/Bibata-Modern-Classic.tar.xz" },
    Pack { id: "bibata-modern-ice", name: "Bibata Modern Ice", desc: "rounded, white", url: "https://github.com/ful1e5/Bibata_Cursor/releases/download/v2.0.7/Bibata-Modern-Ice.tar.xz" },
    Pack { id: "bibata-modern-amber", name: "Bibata Modern Amber", desc: "rounded, amber", url: "https://github.com/ful1e5/Bibata_Cursor/releases/download/v2.0.7/Bibata-Modern-Amber.tar.xz" },
    Pack { id: "phinger", name: "Phinger", desc: "sharp, dark & light variants", url: "https://github.com/phisch/phinger-cursors/releases/download/v2.2/phinger-cursors-variants.tar.bz2" },
    Pack { id: "macos", name: "macOS", desc: "the Apple look", url: "https://github.com/ful1e5/apple_cursor/releases/download/v2.0.1/macOS.tar.xz" },
    Pack { id: "catppuccin-mocha-mauve", name: "Catppuccin Mocha Mauve", desc: "pastel purple", url: "https://github.com/catppuccin/cursors/releases/download/v2.0.0/catppuccin-mocha-mauve-cursors.zip" },
    Pack { id: "catppuccin-mocha-dark", name: "Catppuccin Mocha Dark", desc: "pastel, dark", url: "https://github.com/catppuccin/cursors/releases/download/v2.0.0/catppuccin-mocha-dark-cursors.zip" },
    Pack { id: "nordzy", name: "Nordzy", desc: "nord-colored", url: "https://github.com/guillaumeboehm/Nordzy-cursors/releases/download/v2.4.0/Nordzy-cursors.tar.gz" },
    Pack { id: "rose-pine", name: "BreezeX Rosé Pine", desc: "soft, dusky pink", url: "https://github.com/rose-pine/cursors/releases/download/v1.1.0/BreezeX-RosePine-Linux.tar.xz" },
    Pack { id: "xcursor-pro-dark", name: "XCursor Pro Dark", desc: "clean, modern", url: "https://github.com/ful1e5/XCursor-pro/releases/download/v2.0.2/XCursor-Pro-Dark.tar.xz" },
    Pack { id: "fuchsia-pop", name: "Fuchsia Pop", desc: "Google Fuchsia style", url: "https://github.com/ful1e5/fuchsia-cursor/releases/download/v2.0.1/Fuchsia-Pop.tar.xz" },
    Pack { id: "banana", name: "Banana", desc: "yes, a banana", url: "https://github.com/ful1e5/banana-cursor/releases/download/v2.0.0/Banana.tar.xz" },
];

pub fn user_icons() -> PathBuf {
    crate::data_dir().join("icons")
}

fn search_dirs() -> Vec<PathBuf> {
    let mut v = vec![user_icons(), crate::home().join(".icons")];
    let xdg = std::env::var("XDG_DATA_DIRS").unwrap_or_else(|_| "/usr/local/share:/usr/share".into());
    for d in xdg.split(':').filter(|d| !d.is_empty()) {
        v.push(PathBuf::from(d).join("icons"));
    }
    v.push("/usr/share/pixmaps".into());
    v
}

/// (theme name, directory) of every installed cursor theme, sorted, de-duplicated.
pub fn installed() -> Vec<(String, PathBuf)> {
    let mut out: Vec<(String, PathBuf)> = vec![];
    for d in search_dirs() {
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            let p = e.path();
            let name = e.file_name().to_string_lossy().into_owned();
            if name == "default" || !p.join("cursors").is_dir() {
                continue;
            }
            if !out.iter().any(|(n, _)| *n == name) {
                out.push((name, p));
            }
        }
    }
    out.sort_by_key(|(n, _)| n.to_lowercase());
    out
}

/// Archive member names must be relative and must not climb out with "..".
fn safe_member(name: &str) -> bool {
    !name.starts_with('/') && !name.split('/').any(|c| c == "..")
}

/// Download a pack and install every theme in it. Returns the theme names.
pub fn install(pack: &Pack) -> Result<Vec<String>, String> {
    let stage = crate::cache_dir().join("cursor-stage").join(pack.id);
    let _ = std::fs::remove_dir_all(&stage);
    std::fs::create_dir_all(stage.join("x")).map_err(|e| e.to_string())?;
    let file_name = pack.url.rsplit('/').next().unwrap_or("pack");
    let archive = stage.join(file_name);

    let ok = Command::new("curl")
        .args(["-fsSL", "--max-time", "120", "--max-filesize", "80000000", "-o"])
        .arg(&archive)
        .arg(pack.url)
        .status()
        .map_err(|e| format!("curl: {e}"))?
        .success();
    if !ok {
        return Err(format!("download failed: {}", pack.url));
    }

    // bsdtar reads tar.{gz,xz,bz2} and zip alike, and by default refuses
    // absolute paths, ".." and writing through symlinks. Check the listing anyway.
    let list = Command::new("bsdtar").arg("-tf").arg(&archive).output().map_err(|e| format!("bsdtar: {e}"))?;
    if !list.status.success() {
        return Err("could not read the archive".into());
    }
    let names = String::from_utf8_lossy(&list.stdout);
    if let Some(bad) = names.lines().find(|n| !safe_member(n)) {
        return Err(format!("refusing unsafe archive entry: {bad}"));
    }
    let ok = Command::new("bsdtar")
        .arg("-xf")
        .arg(&archive)
        .arg("-C")
        .arg(stage.join("x"))
        .status()
        .map_err(|e| format!("bsdtar: {e}"))?
        .success();
    if !ok {
        return Err("extracting failed".into());
    }

    // every directory that holds a `cursors/` folder is a theme
    let mut themes = vec![];
    let mut stack = vec![stage.join("x")];
    while let Some(d) = stack.pop() {
        if d.join("cursors").is_dir() && !d.join("cursors").is_symlink() {
            themes.push(d);
            continue;
        }
        if let Ok(rd) = std::fs::read_dir(&d) {
            for e in rd.flatten() {
                if e.file_type().is_ok_and(|t| t.is_dir()) {
                    stack.push(e.path());
                }
            }
        }
    }
    if themes.is_empty() {
        return Err("no cursor theme found in the archive".into());
    }
    std::fs::create_dir_all(user_icons()).map_err(|e| e.to_string())?;
    let mut names = vec![];
    for t in themes {
        let name = t.file_name().unwrap().to_string_lossy().into_owned();
        let dest = user_icons().join(&name);
        let _ = std::fs::remove_dir_all(&dest);
        std::fs::rename(&t, &dest).map_err(|e| format!("{name}: {e}"))?;
        names.push(name);
    }
    let _ = std::fs::remove_dir_all(&stage);
    names.sort();
    Ok(names)
}

/// Make `name` the default for apps that read the XDG "default" theme
/// (`~/.local/share/icons/default/index.theme`), and for GTK via gsettings if present.
pub fn set_system_default(name: &str) {
    let d = user_icons().join("default");
    if std::fs::create_dir_all(&d).is_ok() {
        let _ = std::fs::write(d.join("index.theme"), format!("[Icon Theme]\nName=Default\nComment=set by cry-cursor\nInherits={name}\n"));
    }
    if crate::which("gsettings") {
        let _ = Command::new("gsettings").args(["set", "org.gnome.desktop.interface", "cursor-theme", name]).output();
    }
}

/// Which installed theme came from this pack (best guess by name).
pub fn pack_installed(pack: &Pack, installed: &[(String, PathBuf)]) -> bool {
    let key = pack.url.rsplit('/').next().unwrap_or("").split('.').next().unwrap_or("").to_lowercase();
    let key = key.trim_end_matches("-linux").trim_end_matches("-variants").trim_end_matches("-cursors");
    installed.iter().any(|(n, _)| n.to_lowercase().starts_with(key))
}

/// Load one cursor image (largest frame ≤ size*2) from a theme dir: (w, h, rgba).
pub fn preview(theme_dir: &Path, cursor: &str) -> Option<(u32, u32, Vec<u8>)> {
    let names: &[&str] = match cursor {
        "default" => &["default", "left_ptr", "arrow"],
        "pointer" => &["pointer", "hand2", "hand1"],
        "text" => &["text", "xterm", "ibeam"],
        "wait" => &["wait", "watch", "progress"],
        "move" => &["move", "fleur", "grabbing"],
        _ => &["default", "left_ptr"],
    };
    for n in names {
        let p = theme_dir.join("cursors").join(n);
        if let Ok(data) = std::fs::read(&p) {
            let img = data_to_rgba(&data);
            if img.0 > 0 {
                return Some(img);
            }
        }
    }
    None
}

/// Parse an xcursor file and return the frame nearest 48px, as RGBA.
fn data_to_rgba(data: &[u8]) -> (u32, u32, Vec<u8>) {
    // minimal Xcursor parser (format: "Xcur", header, TOC of chunks; image chunk type 0xfffd0002)
    let u32le = |o: usize| -> u32 { data.get(o..o + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]])).unwrap_or(0) };
    if data.len() < 16 || &data[0..4] != b"Xcur" {
        return (0, 0, vec![]);
    }
    let ntoc = u32le(12) as usize;
    let mut best: Option<(u32, usize)> = None;
    for i in 0..ntoc.min(256) {
        let e = 16 + i * 12;
        if u32le(e) != 0xfffd_0002 {
            continue;
        }
        let size = u32le(e + 4);
        let pos = u32le(e + 8) as usize;
        let score = (size as i64 - 48).abs();
        if best.map_or(true, |(s, _)| score < (s as i64 - 48).abs()) {
            best = Some((size, pos));
        }
    }
    let Some((_, pos)) = best else { return (0, 0, vec![]) };
    let w = u32le(pos + 16);
    let h = u32le(pos + 20);
    let px = pos + 36;
    if w == 0 || h == 0 || w > 512 || h > 512 || data.len() < px + (w * h * 4) as usize {
        return (0, 0, vec![]);
    }
    // ARGB premultiplied, little-endian → RGBA straight
    let mut out = Vec::with_capacity((w * h * 4) as usize);
    for c in data[px..px + (w * h * 4) as usize].chunks_exact(4) {
        let (b, g, r, a) = (c[0], c[1], c[2], c[3]);
        let un = |v: u8| if a == 0 { 0 } else { ((v as u32 * 255) / a as u32).min(255) as u8 };
        out.extend_from_slice(&[un(r), un(g), un(b), a]);
    }
    (w, h, out)
}
