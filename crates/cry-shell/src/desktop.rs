//! .desktop entries and app icons (PNG + SVG from icon themes),
//! for the dock and the launcher.

use std::{collections::HashMap, path::PathBuf};

use egui::{Color32, ColorImage, Painter, Rect, TextureHandle, TextureOptions};

#[derive(Clone, Debug, Default)]
pub struct Entry {
    /// file name without ".desktop"
    pub id: String,
    pub name: String,
    pub generic: String,
    pub comment: String,
    pub exec: String,
    pub icon: String,
    pub keywords: String,
    pub terminal: bool,
    pub wm_class: String,
    /// MimeType= list
    pub mime: Vec<String>,
}

fn data_dirs() -> Vec<PathBuf> {
    let mut v = vec![cry_common::data_dir()];
    let xdg = std::env::var("XDG_DATA_DIRS").unwrap_or_else(|_| "/usr/local/share:/usr/share".into());
    for d in xdg.split(':').filter(|d| !d.is_empty()) {
        let p = PathBuf::from(d);
        if !v.contains(&p) {
            v.push(p);
        }
    }
    for extra in ["/var/lib/flatpak/exports/share", "/usr/share"] {
        let p = PathBuf::from(extra);
        if !v.contains(&p) {
            v.push(p);
        }
    }
    v.push(cry_common::home().join(".local/share/flatpak/exports/share"));
    v
}

/// Every visible application, de-duplicated by id (user entries win), sorted by name.
pub fn entries() -> Vec<Entry> {
    let mut out: Vec<Entry> = vec![];
    for d in data_dirs() {
        let Ok(rd) = std::fs::read_dir(d.join("applications")) else { continue };
        for f in rd.flatten() {
            let p = f.path();
            if p.extension().and_then(|e| e.to_str()) != Some("desktop") {
                continue;
            }
            let id = p.file_stem().unwrap_or_default().to_string_lossy().into_owned();
            if out.iter().any(|e| e.id == id) {
                continue;
            }
            if let Some(e) = parse(&p, id) {
                out.push(e);
            }
        }
    }
    out.sort_by_key(|e| e.name.to_lowercase());
    out
}

fn parse(p: &std::path::Path, id: String) -> Option<Entry> {
    let text = std::fs::read_to_string(p).ok()?;
    let mut e = Entry { id, ..Default::default() };
    let mut in_main = false;
    let mut hidden = false;
    let mut app = false;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_main = line == "[Desktop Entry]";
            continue;
        }
        if !in_main {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else { continue };
        let v = v.trim().to_string();
        match k.trim() {
            "Name" => e.name = v,
            "GenericName" => e.generic = v,
            "Comment" => e.comment = v,
            "Exec" => e.exec = clean_exec(&v),
            "Icon" => e.icon = v,
            "Keywords" => e.keywords = v,
            "Terminal" => e.terminal = v == "true",
            "StartupWMClass" => e.wm_class = v,
            "MimeType" => e.mime = v.split(';').filter(|m| !m.is_empty()).map(String::from).collect(),
            "NoDisplay" | "Hidden" => hidden |= v == "true",
            "Type" => app = v == "Application",
            _ => {}
        }
    }
    (app && !hidden && !e.name.is_empty() && !e.exec.is_empty()).then_some(e)
}

/// Drop %f %U ... field codes.
fn clean_exec(s: &str) -> String {
    s.split_whitespace()
        .filter(|w| !(w.len() == 2 && w.starts_with('%')))
        .collect::<Vec<_>>()
        .join(" ")
        .replace("%%", "%")
}

impl Entry {
    pub fn launch(&self) {
        let cmd = if self.terminal {
            let term = cry_common::config::Config::load().map(|c| c.general.terminal).unwrap_or_else(|_| "foot".into());
            format!("{term} -e {}", self.exec)
        } else {
            self.exec.clone()
        };
        spawn(&cmd);
    }

    /// Open files with this app.
    pub fn launch_with(&self, files: &[std::path::PathBuf]) {
        let args: Vec<String> = files.iter().map(|f| format!("'{}'", f.to_string_lossy().replace('\'', "'\\''"))).collect();
        let mut e = self.clone();
        e.exec = format!("{} {}", self.exec, args.join(" "));
        e.launch();
    }

    /// Does a window's app_id belong to this entry?
    pub fn matches(&self, app_id: &str) -> bool {
        let a = app_id.to_lowercase();
        if a.is_empty() {
            return false;
        }
        let id = self.id.to_lowercase();
        let bin = self.exec.split_whitespace().next().unwrap_or("").rsplit('/').next().unwrap_or("").to_lowercase();
        id == a
            || self.wm_class.to_lowercase() == a
            || id.rsplit('.').next() == Some(a.as_str())
            || a.rsplit('.').next() == Some(id.as_str())
            || bin == a
            || self.name.to_lowercase() == a
    }
}

/// Run a command detached from us.
pub fn spawn(cmd: &str) {
    let _ = std::process::Command::new("/bin/sh").arg("-c").arg(format!("setsid -f {cmd} >/dev/null 2>&1 || {cmd} &")).spawn().map(|mut c| {
        std::thread::spawn(move || {
            let _ = c.wait();
        })
    });
}

// ───────────────────────────── icons ─────────────────────────────

/// Locate an icon file by name (or absolute path).
pub fn find_icon(name: &str) -> Option<PathBuf> {
    if name.is_empty() {
        return None;
    }
    if name.starts_with('/') {
        let p = PathBuf::from(name);
        return p.is_file().then_some(p);
    }
    let mut themes: Vec<String> = vec![];
    if let Some(t) = user_icon_theme() {
        themes.push(t);
    }
    for t in ["hicolor", "Adwaita", "breeze", "Papirus"] {
        if !themes.iter().any(|x| x == t) {
            themes.push(t.into());
        }
    }
    let mut bases = vec![cry_common::home().join(".icons")];
    bases.extend(data_dirs().into_iter().map(|d| d.join("icons")));
    let sizes = ["scalable", "512x512", "256x256", "192x192", "128x128", "96x96", "64x64", "48x48", "32x32"];
    for t in &themes {
        for b in &bases {
            let root = b.join(t);
            if !root.is_dir() {
                continue;
            }
            for s in sizes {
                for cat in ["apps", "applications", "places", "devices", "categories", "mimetypes"] {
                    for ext in ["svg", "png"] {
                        let p = root.join(s).join(cat).join(format!("{name}.{ext}"));
                        if p.is_file() {
                            return Some(p);
                        }
                        // some themes are laid out <cat>/<size>
                        let p = root.join(cat).join(s).join(format!("{name}.{ext}"));
                        if p.is_file() {
                            return Some(p);
                        }
                    }
                }
            }
        }
    }
    for d in data_dirs() {
        for ext in ["svg", "png"] {
            let p = d.join("pixmaps").join(format!("{name}.{ext}"));
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

fn user_icon_theme() -> Option<String> {
    let f = cry_common::home().join(".config/gtk-3.0/settings.ini");
    let t = std::fs::read_to_string(f).ok()?;
    t.lines().find_map(|l| l.trim().strip_prefix("gtk-icon-theme-name=").map(|v| v.trim().trim_matches('"').to_string()))
}

/// Load an icon at `px` pixels square.
pub fn load_icon(path: &std::path::Path, px: u32) -> Option<ColorImage> {
    let px = px.clamp(8, 512);
    if path.extension().and_then(|e| e.to_str()) == Some("svg") {
        let data = std::fs::read(path).ok()?;
        let tree = resvg::usvg::Tree::from_data(&data, &resvg::usvg::Options::default()).ok()?;
        let size = tree.size();
        let k = px as f32 / size.width().max(size.height());
        let mut pm = resvg::tiny_skia::Pixmap::new(px, px)?;
        let dx = (px as f32 - size.width() * k) / 2.0;
        let dy = (px as f32 - size.height() * k) / 2.0;
        resvg::render(&tree, resvg::tiny_skia::Transform::from_row(k, 0.0, 0.0, k, dx, dy), &mut pm.as_mut());
        Some(ColorImage::from_rgba_premultiplied([px as usize, px as usize], pm.data()))
    } else {
        let img = image::open(path).ok()?;
        let img = img.resize(px, px, image::imageops::FilterType::Lanczos3).to_rgba8();
        Some(ColorImage::from_rgba_unmultiplied([img.width() as usize, img.height() as usize], img.as_raw()))
    }
}

pub const CRYWM_ICON: &[u8] = include_bytes!("../../../assets/crywm-128.png");

/// Icon textures per egui context, loaded once.
#[derive(Default)]
pub struct IconCache {
    /// keyed by egui context too: every surface (one per monitor) has its own
    /// context, and a texture only exists in the context that loaded it.
    map: HashMap<(u64, String, u32), Option<TextureHandle>>,
}

/// A stable id for an egui context (stored inside it on first use).
pub fn ctx_id(ctx: &egui::Context) -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(1);
    ctx.data_mut(|d| *d.get_temp_mut_or_insert_with(egui::Id::NULL.with("cry-ctx-id"), || NEXT.fetch_add(1, Ordering::Relaxed)))
}

impl IconCache {
    pub fn get(&mut self, ctx: &egui::Context, name: &str, px: u32) -> Option<TextureHandle> {
        let key = (ctx_id(ctx), name.to_string(), px);
        if let Some(t) = self.map.get(&key) {
            return t.clone();
        }
        let img = if matches!(name, "crywm" | "crywm-setup") {
            image::load_from_memory(CRYWM_ICON).ok().map(|i| {
                let i = i.resize(px, px, image::imageops::FilterType::Lanczos3).to_rgba8();
                ColorImage::from_rgba_unmultiplied([i.width() as usize, i.height() as usize], i.as_raw())
            })
        } else {
            find_icon(name).and_then(|p| load_icon(&p, px))
        };
        let tex = img.map(|img| ctx.load_texture(format!("icon:{name}:{px}"), img, TextureOptions::LINEAR));
        self.map.insert(key, tex.clone());
        tex
    }
}

/// The fallback when an app has no icon: a soft colored tile with its initial.
pub fn letter_tile(p: &Painter, rect: Rect, name: &str) {
    let h = name.bytes().fold(5381u32, |h, b| h.wrapping_mul(33) ^ b as u32);
    let hue = (h % 360) as f32 / 360.0;
    let fill = Color32::from(egui::ecolor::Hsva::new(hue, 0.45, 0.42, 1.0));
    let edge = Color32::from(egui::ecolor::Hsva::new(hue, 0.5, 0.75, 1.0));
    let r = rect.width() * 0.26;
    p.rect_filled(rect, r, fill);
    p.rect_stroke(rect, r, egui::Stroke::new(1.0, edge.gamma_multiply(0.5)), egui::StrokeKind::Inside);
    let letter = name.chars().find(|c| c.is_alphanumeric()).unwrap_or('?').to_uppercase().to_string();
    p.text(rect.center(), egui::Align2::CENTER_CENTER, letter, egui::FontId::proportional(rect.height() * 0.48), edge.lerp_to_gamma(Color32::WHITE, 0.6));
}

/// Best icon name for an app (desktop entry's icon, else the name itself).
pub fn icon_for_app(entries: &[Entry], app: &str) -> String {
    entries
        .iter()
        .find(|e| e.matches(app) || e.name.eq_ignore_ascii_case(app))
        .map(|e| e.icon.clone())
        .filter(|i| !i.is_empty())
        .unwrap_or_else(|| app.to_lowercase())
}
