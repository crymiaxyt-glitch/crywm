//! puddle — a file manager for crywm.
//!
//!   puddle [FOLDER]
//!
//! Enter open · Backspace / Alt+↑ up · Alt+← / Alt+→ back / forward
//! F2 rename · Delete trash · Shift+Delete delete for good · Ctrl+Z undo trash
//! Ctrl+C / Ctrl+X / Ctrl+V copy, cut, paste · Ctrl+A select all
//! Ctrl+H hidden files · Ctrl+L type a path · Ctrl+F search · Ctrl+1 / Ctrl+2 grid / list
//! puddle --pick [--multiple] [--folder] [--save NAME] [--title T] [--accept png,image/*] [DIR]
//!   file picker for other apps: prints the chosen paths, one per line (exit 1 = cancelled)
//! Ctrl+T new tab · Ctrl+W close tab · Ctrl+Tab next tab · F3 preview panel
//! in a git folder: coloured changes, right-click for stage / commit / pull / push
//! Ctrl+Shift+N new folder · F5 refresh · drag files onto a folder to move them (hold Ctrl to copy)
#![allow(deprecated)]

mod fsops;
mod git;

use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{channel, Receiver, Sender},
        Arc, Mutex,
    },
    time::{Duration, Instant, SystemTime},
};

use cry_shell::style::{fonts, theme};
use eframe::egui::{self, pos2, vec2, Align, Align2, Color32, ColorImage, CursorIcon, FontId, Key, Layout, Margin, Pos2, Rect, RichText, Sense, Stroke, StrokeKind, TextureHandle, TextureOptions};
use fsops::{Entry, Kind, Op};

#[derive(Clone, Debug, PartialEq)]
enum Loc {
    Dir(PathBuf),
    Trash,
    Search(PathBuf, String),
}

impl Loc {
    fn dir(&self) -> Option<&Path> {
        match self {
            Loc::Dir(p) => Some(p),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum View {
    Grid,
    List,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SortBy {
    Name,
    Size,
    Modified,
    Kind,
}

enum Dialog {
    Rename(PathBuf, String),
    NewFolder(String),
    NewFile(String),
    ConfirmDelete(Vec<PathBuf>),
    Props(Entry, Arc<Mutex<Option<(u64, u64)>>>),
    OpenWith(Vec<PathBuf>),
    /// commit message, stage everything first
    Commit(String, bool),
    /// repository url
    Clone(String),
    ConfirmDiscard(Vec<PathBuf>),
}

/// puddle as a file picker for another app (`--pick`)
#[derive(Clone, Default)]
struct Pick {
    multiple: bool,
    folder: bool,
    /// save mode: the file name being typed
    save: Option<String>,
    title: String,
    /// extensions ("png") and mime groups ("image/*"); empty = everything
    accept: Vec<String>,
}

impl Pick {
    fn parse(args: &[String]) -> Option<(Pick, Option<String>)> {
        if !args.iter().any(|a| a == "--pick") {
            return None;
        }
        let mut p = Pick::default();
        let mut start = None;
        let mut it = args.iter();
        while let Some(a) = it.next() {
            match a.as_str() {
                "--pick" => {}
                "--multiple" => p.multiple = true,
                "--folder" => p.folder = true,
                "--save" => p.save = Some(it.next().cloned().unwrap_or_default()),
                "--title" => p.title = it.next().cloned().unwrap_or_default(),
                "--accept" => p.accept = it.next().map(|l| l.split(',').map(|x| x.trim().trim_start_matches('.').to_lowercase()).filter(|x| !x.is_empty()).collect()).unwrap_or_default(),
                other => start = Some(other.to_string()),
            }
        }
        if p.title.is_empty() {
            p.title = if p.save.is_some() { "Save as" } else if p.folder { "Choose a folder" } else if p.multiple { "Choose files" } else { "Choose a file" }.into();
        }
        Some((p, start))
    }

    fn accepts(&self, e: &Entry) -> bool {
        if e.is_dir || self.accept.is_empty() {
            return true;
        }
        let ext = e.path.extension().and_then(|x| x.to_str()).unwrap_or("").to_lowercase();
        self.accept.iter().any(|a| match a.split_once('/') {
            Some((group, "*")) => matches!((group, e.kind), ("image", Kind::Image) | ("video", Kind::Video) | ("audio", Kind::Audio) | ("text", Kind::Text | Kind::Code)),
            Some((_, sub)) => ext == sub || (sub == "jpeg" && ext == "jpg"),
            None => ext == *a,
        })
    }
}

/// a background tab: where it is and its history
#[derive(Clone)]
struct Tab {
    loc: Loc,
    back: Vec<Loc>,
    fwd: Vec<Loc>,
}

struct Place {
    name: String,
    loc: Loc,
    glyph: Glyph,
}

#[derive(Clone, Copy, PartialEq)]
enum Glyph {
    Home,
    Desktop,
    Docs,
    Down,
    Pics,
    Music,
    Video,
    Trash,
    Drive,
    Root,
    Star,
}

struct Running {
    verb: &'static str,
    prog: Arc<fsops::Progress>,
    started: Instant,
}

struct Files {
    loc: Loc,
    back: Vec<Loc>,
    fwd: Vec<Loc>,
    entries: Vec<Entry>,
    shown: Vec<usize>,
    dirty: bool,
    gen: u64,
    list_tx: Sender<(u64, Result<Vec<Entry>, String>)>,
    list_rx: Receiver<(u64, Result<Vec<Entry>, String>)>,
    loading: bool,
    error: Option<String>,
    sel: HashSet<PathBuf>,
    cursor: Option<usize>,
    anchor: Option<usize>,
    view: View,
    hidden: bool,
    sort: (SortBy, bool),
    filter: String,
    focus_filter: bool,
    path_edit: Option<String>,
    clip: Option<(Vec<PathBuf>, bool)>,
    ops: Vec<Running>,
    done_tx: Sender<fsops::Done>,
    done_rx: Receiver<fsops::Done>,
    undo: Option<Vec<cry_common::trash::Trashed>>,
    toasts: Vec<(String, Instant, bool)>,
    dialog: Option<Dialog>,
    places: Vec<Place>,
    drives_at: Instant,
    thumbs: HashMap<PathBuf, Option<TextureHandle>>,
    thumb_tx: Sender<(PathBuf, Option<ColorImage>)>,
    thumb_rx: Receiver<(PathBuf, Option<ColorImage>)>,
    thumb_jobs: usize,
    dir_mtime: Option<SystemTime>,
    checked_at: Instant,
    free: Option<(u64, u64)>,
    drag: Option<Vec<PathBuf>>,
    drop_on: Option<PathBuf>,
    apps: Option<Vec<cry_shell::desktop::Entry>>,
    search_cancel: Arc<AtomicBool>,
    scroll_to: Option<usize>,
    cols: usize,
    ctx: egui::Context,
    opened: Instant,
    /// git info for the folder shown (None = not a repo)
    git: Option<git::Info>,
    git_tx: Sender<(u64, Option<git::Info>)>,
    git_rx: Receiver<(u64, Option<git::Info>)>,
    git_at: Instant,
    /// a git pull/push/clone/commit running in the background
    git_busy: Option<&'static str>,
    act_tx: Sender<Result<String, String>>,
    act_rx: Receiver<Result<String, String>>,
    tabs: Vec<Tab>,
    tab: usize,
    preview: bool,
    preview_text: Option<(PathBuf, Option<String>)>,
    started: Instant,
    test_step: i32,
    pick: Option<Pick>,
}

fn home() -> PathBuf {
    cry_common::home()
}

fn short(p: &Path) -> String {
    let h = home();
    match p.strip_prefix(&h) {
        Ok(r) if r.as_os_str().is_empty() => "~".into(),
        Ok(r) => format!("~/{}", r.display()),
        Err(_) => p.display().to_string(),
    }
}

fn places() -> Vec<Place> {
    let h = home();
    let mut v = vec![Place { name: "Home".into(), loc: Loc::Dir(h.clone()), glyph: Glyph::Home }];
    for (key, fallback, name, g) in [
        ("DESKTOP", "Desktop", "Desktop", Glyph::Desktop),
        ("DOCUMENTS", "Documents", "Documents", Glyph::Docs),
        ("DOWNLOAD", "Downloads", "Downloads", Glyph::Down),
        ("PICTURES", "Pictures", "Pictures", Glyph::Pics),
        ("MUSIC", "Music", "Music", Glyph::Music),
        ("VIDEOS", "Videos", "Videos", Glyph::Video),
    ] {
        let p = cry_common::sys::user_dir(key, fallback);
        if p.is_dir() && p != h {
            v.push(Place { name: name.into(), loc: Loc::Dir(p), glyph: g });
        }
    }
    // GTK bookmarks (shared with other file managers)
    let bm = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).unwrap_or_else(|| h.join(".config")).join("gtk-3.0/bookmarks");
    for line in std::fs::read_to_string(bm).unwrap_or_default().lines() {
        let (uri, label) = line.split_once(' ').map(|(a, b)| (a, Some(b))).unwrap_or((line, None));
        if let Some(path) = uri.strip_prefix("file://") {
            let p = PathBuf::from(decode_uri(path));
            if p.is_dir() && !v.iter().any(|x| x.loc == Loc::Dir(p.clone())) {
                let name = label.map(String::from).unwrap_or_else(|| p.file_name().unwrap_or_default().to_string_lossy().to_string());
                v.push(Place { name, loc: Loc::Dir(p), glyph: Glyph::Star });
            }
        }
    }
    v.push(Place { name: "Trash".into(), loc: Loc::Trash, glyph: Glyph::Trash });
    v.push(Place { name: "Computer".into(), loc: Loc::Dir("/".into()), glyph: Glyph::Root });
    let user = std::env::var("USER").unwrap_or_default();
    for base in [PathBuf::from(format!("/run/media/{user}")), PathBuf::from("/media"), PathBuf::from("/mnt")] {
        if let Ok(rd) = std::fs::read_dir(&base) {
            for e in rd.flatten() {
                if e.path().is_dir() {
                    v.push(Place { name: e.file_name().to_string_lossy().to_string(), loc: Loc::Dir(e.path()), glyph: Glyph::Drive });
                }
            }
        }
    }
    v
}

fn decode_uri(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = vec![];
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn uri(p: &Path) -> String {
    let mut s = String::from("file://");
    for b in p.to_string_lossy().bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'/' | b'-' | b'_' | b'.' | b'~' => s.push(b as char),
            _ => s.push_str(&format!("%{b:02X}")),
        }
    }
    s
}

fn fmt_time(t: SystemTime) -> String {
    let secs = t.duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
    let age = now - secs;
    if age < 60 {
        return "just now".into();
    }
    if age < 3600 {
        return format!("{} min ago", age / 60);
    }
    if age < 86400 {
        return format!("{} h ago", age / 3600);
    }
    if age < 86400 * 7 {
        return format!("{} days ago", age / 86400);
    }
    // civil date (UTC is close enough for "when")
    let days = secs.div_euclid(86400);
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    const MON: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    format!("{d} {} {y}", MON[(m - 1) as usize])
}

fn thumb_cache(p: &Path, e: &Entry) -> PathBuf {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    p.hash(&mut h);
    e.size.hash(&mut h);
    e.modified.hash(&mut h);
    let base = std::env::var_os("XDG_CACHE_HOME").map(PathBuf::from).unwrap_or_else(|| home().join(".cache"));
    base.join("puddle/thumbs").join(format!("{:016x}.png", h.finish()))
}

fn make_thumb(p: &Path, cache: &Path) -> Option<ColorImage> {
    let img = if let Ok(i) = image::open(cache) {
        i.to_rgba8()
    } else {
        let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
        let full = if ext == "svg" {
            let path = cry_shell::desktop::load_icon(p, 128)?;
            return Some(path);
        } else {
            image::open(p).ok()?
        };
        let t = full.thumbnail(192, 192).to_rgba8();
        if let Some(d) = cache.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        let _ = t.save_with_format(cache, image::ImageFormat::Png);
        t
    };
    Some(ColorImage::from_rgba_unmultiplied([img.width() as usize, img.height() as usize], img.as_raw()))
}

// ───────────── icons ─────────────

fn draw_glyph(p: &egui::Painter, r: Rect, g: Glyph, c: Color32) {
    let s = Stroke::new(1.6, c);
    let ctr = r.center();
    let w = r.width();
    match g {
        Glyph::Home => {
            p.line(vec![pos2(r.left(), ctr.y), pos2(ctr.x, r.top() + 1.0), pos2(r.right(), ctr.y)], s);
            p.line(vec![pos2(r.left() + w * 0.18, ctr.y - 1.0), pos2(r.left() + w * 0.18, r.bottom()), pos2(r.right() - w * 0.18, r.bottom()), pos2(r.right() - w * 0.18, ctr.y - 1.0)], s);
        }
        Glyph::Desktop => {
            p.rect_stroke(Rect::from_min_max(r.min, pos2(r.right(), r.bottom() - w * 0.28)), 2.0, s, StrokeKind::Inside);
            p.line_segment([pos2(ctr.x - w * 0.25, r.bottom()), pos2(ctr.x + w * 0.25, r.bottom())], s);
        }
        Glyph::Docs => {
            p.rect_stroke(r.shrink2(vec2(w * 0.15, 0.0)), 2.0, s, StrokeKind::Inside);
            for i in 0..3 {
                let y = r.top() + w * (0.3 + i as f32 * 0.2);
                p.line_segment([pos2(r.left() + w * 0.3, y), pos2(r.right() - w * 0.3, y)], Stroke::new(1.2, c));
            }
        }
        Glyph::Down => {
            p.line_segment([pos2(ctr.x, r.top()), pos2(ctr.x, r.bottom() - w * 0.25)], s);
            p.line(vec![pos2(ctr.x - w * 0.28, ctr.y - 1.0), pos2(ctr.x, r.bottom() - w * 0.25), pos2(ctr.x + w * 0.28, ctr.y - 1.0)], s);
            p.line_segment([pos2(r.left(), r.bottom()), pos2(r.right(), r.bottom())], s);
        }
        Glyph::Pics => {
            p.rect_stroke(r, 2.0, s, StrokeKind::Inside);
            p.line(vec![pos2(r.left() + 1.0, r.bottom() - 2.0), pos2(r.left() + w * 0.38, ctr.y), pos2(r.right() - 1.0, r.bottom() - 2.0)], Stroke::new(1.2, c));
            p.circle_filled(pos2(r.right() - w * 0.3, r.top() + w * 0.3), 1.6, c);
        }
        Glyph::Music => {
            p.circle_stroke(pos2(r.left() + w * 0.25, r.bottom() - w * 0.2), w * 0.18, s);
            p.line(vec![pos2(r.left() + w * 0.43, r.bottom() - w * 0.2), pos2(r.left() + w * 0.43, r.top()), pos2(r.right(), r.top() + w * 0.15)], s);
        }
        Glyph::Video => {
            p.rect_stroke(Rect::from_min_max(pos2(r.left(), r.top() + w * 0.2), pos2(r.right() - w * 0.3, r.bottom() - w * 0.2)), 2.0, s, StrokeKind::Inside);
            p.line(vec![pos2(r.right() - w * 0.28, ctr.y), pos2(r.right(), r.top() + w * 0.25), pos2(r.right(), r.bottom() - w * 0.25), pos2(r.right() - w * 0.28, ctr.y)], s);
        }
        Glyph::Trash => {
            p.line_segment([pos2(r.left(), r.top() + 3.0), pos2(r.right(), r.top() + 3.0)], s);
            p.line(vec![pos2(r.left() + 2.0, r.top() + 4.0), pos2(r.left() + 3.5, r.bottom()), pos2(r.right() - 3.5, r.bottom()), pos2(r.right() - 2.0, r.top() + 4.0)], s);
            p.line_segment([pos2(ctr.x - 2.5, r.top()), pos2(ctr.x + 2.5, r.top())], s);
        }
        Glyph::Drive => {
            p.rect_stroke(r.shrink2(vec2(0.0, w * 0.22)), 3.0, s, StrokeKind::Inside);
            p.circle_filled(pos2(r.right() - w * 0.25, ctr.y), 1.4, c);
        }
        Glyph::Root => {
            p.rect_stroke(Rect::from_min_max(pos2(r.left() + w * 0.2, r.top()), pos2(r.right() - w * 0.2, r.bottom())), 2.0, s, StrokeKind::Inside);
            p.line_segment([pos2(r.left() + w * 0.35, r.top() + w * 0.3), pos2(r.right() - w * 0.35, r.top() + w * 0.3)], Stroke::new(1.2, c));
            p.line_segment([pos2(r.left() + w * 0.35, r.top() + w * 0.48), pos2(r.right() - w * 0.35, r.top() + w * 0.48)], Stroke::new(1.2, c));
        }
        Glyph::Star => {
            let pts: Vec<Pos2> = (0..10)
                .map(|i| {
                    let a = -std::f32::consts::FRAC_PI_2 + i as f32 * std::f32::consts::PI / 5.0;
                    let rr = if i % 2 == 0 { w / 2.0 } else { w / 4.5 };
                    ctr + vec2(a.cos(), a.sin()) * rr
                })
                .collect();
            p.add(egui::Shape::closed_line(pts, s));
        }
    }
}

/// A folder: a back plate with a tab and a lighter front.
fn draw_folder(p: &egui::Painter, r: Rect, accent: Color32, glyph: Option<Glyph>, open: bool) {
    let w = r.width();
    let h = r.height() * 0.78;
    let body = Rect::from_min_size(pos2(r.left(), r.center().y - h / 2.0 + w * 0.04), vec2(w, h));
    let back = accent.lerp_to_gamma(Color32::BLACK, 0.35);
    let tab = Rect::from_min_size(pos2(body.left(), body.top() - w * 0.08), vec2(w * 0.42, w * 0.16));
    p.rect_filled(tab, w * 0.05, back);
    p.rect_filled(body, w * 0.07, back);
    let lift = if open { w * 0.1 } else { w * 0.06 };
    let front = Rect::from_min_max(pos2(body.left(), body.top() + lift), body.max);
    p.rect_filled(front, w * 0.07, accent.lerp_to_gamma(Color32::WHITE, 0.08));
    p.line_segment([pos2(front.left() + w * 0.06, front.top() + 1.0), pos2(front.right() - w * 0.06, front.top() + 1.0)], Stroke::new(1.0, Color32::from_white_alpha(70)));
    if let Some(g) = glyph {
        let gr = Rect::from_center_size(front.center() + vec2(0.0, w * 0.02), vec2(w * 0.3, w * 0.3));
        draw_glyph(p, gr, g, Color32::from_black_alpha(130));
    }
}

/// A sheet with a folded corner and a coloured label with the extension.
fn draw_file(p: &egui::Painter, r: Rect, e: &Entry) {
    let w = r.width() * 0.74;
    let h = r.height() * 0.94;
    let sheet = Rect::from_center_size(r.center(), vec2(w, h));
    let fold = w * 0.28;
    let pts = vec![sheet.left_top(), pos2(sheet.right() - fold, sheet.top()), pos2(sheet.right(), sheet.top() + fold), sheet.right_bottom(), sheet.left_bottom()];
    p.add(egui::Shape::convex_polygon(pts, Color32::from_rgb(226, 228, 236), Stroke::NONE));
    p.add(egui::Shape::convex_polygon(vec![pos2(sheet.right() - fold, sheet.top()), pos2(sheet.right() - fold, sheet.top() + fold), pos2(sheet.right(), sheet.top() + fold)], Color32::from_rgb(180, 182, 194), Stroke::NONE));
    let [cr, cg, cb] = e.kind.color();
    let col = Color32::from_rgb(cr, cg, cb);
    let ext = e.name.rsplit_once('.').map(|(_, x)| x.to_uppercase()).filter(|x| x.len() <= 5 && !e.name.starts_with('.') || e.name.matches('.').count() > 1).unwrap_or_default();
    let band = Rect::from_min_size(pos2(sheet.left() - w * 0.08, sheet.bottom() - h * 0.42), vec2(w * 0.8, h * 0.24));
    if !ext.is_empty() && r.width() < 34.0 {
        // too small to read: just the colour
        p.rect_filled(band, 1.5, col);
    } else if !ext.is_empty() {
        p.rect_filled(band, 3.0, col);
        let fs = (band.height() * 0.62).max(7.0);
        p.text(band.center(), Align2::CENTER_CENTER, ext, FontId::proportional(fs), Color32::WHITE);
    } else {
        for i in 0..4 {
            let y = sheet.top() + h * (0.3 + i as f32 * 0.14);
            p.line_segment([pos2(sheet.left() + w * 0.18, y), pos2(sheet.right() - w * 0.18, y)], Stroke::new(1.5, col.gamma_multiply(0.7)));
        }
    }
    if e.kind == Kind::Exec {
        p.text(sheet.center() - vec2(0.0, h * 0.12), Align2::CENTER_CENTER, ">_", FontId::monospace(w * 0.3), col);
    }
}

// ───────────── the app ─────────────

impl Files {
    fn new(cc: &eframe::CreationContext, start: PathBuf) -> Files {
        cc.egui_ctx.set_fonts(fonts());
        let t = theme();
        t.apply(&cc.egui_ctx);
        cc.egui_ctx.all_styles_mut(|s| {
            s.visuals.panel_fill = Color32::from_rgb(13, 13, 16);
            s.spacing.item_spacing = vec2(8.0, 6.0);
            s.visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, Color32::from_white_alpha(14));
        });
        let (list_tx, list_rx) = channel();
        let (done_tx, done_rx) = channel();
        let (thumb_tx, thumb_rx) = channel();
        let (git_tx, git_rx) = channel();
        let (act_tx, act_rx) = channel();
        let loc = match start.to_str() {
            Some("trash:") | Some("trash:///") => Loc::Trash,
            _ => Loc::Dir(start),
        };
        let mut f = Files {
            loc: loc.clone(),
            back: vec![],
            fwd: vec![],
            entries: vec![],
            shown: vec![],
            dirty: true,
            gen: 0,
            list_tx,
            list_rx,
            loading: false,
            error: None,
            sel: HashSet::new(),
            cursor: None,
            anchor: None,
            view: if std::env::var("PUDDLE_VIEW").as_deref() == Ok("list") { View::List } else { View::Grid },
            hidden: false,
            sort: (SortBy::Name, true),
            filter: String::new(),
            focus_filter: false,
            path_edit: None,
            clip: None,
            ops: vec![],
            done_tx,
            done_rx,
            undo: None,
            toasts: vec![],
            dialog: None,
            places: places(),
            drives_at: Instant::now(),
            thumbs: HashMap::new(),
            thumb_tx,
            thumb_rx,
            thumb_jobs: 0,
            dir_mtime: None,
            checked_at: Instant::now(),
            free: None,
            drag: None,
            drop_on: None,
            apps: None,
            search_cancel: Arc::new(AtomicBool::new(false)),
            scroll_to: None,
            cols: 1,
            ctx: cc.egui_ctx.clone(),
            opened: Instant::now(),
            git: None,
            git_tx,
            git_rx,
            git_at: Instant::now(),
            git_busy: None,
            act_tx,
            act_rx,
            tabs: vec![],
            tab: 0,
            preview: std::env::var_os("PUDDLE_PREVIEW").is_some(),
            preview_text: None,
            started: Instant::now(),
            test_step: -1,
            pick: None,
        };
        f.reload();
        f
    }

    fn reload(&mut self) {
        self.gen += 1;
        self.loading = true;
        self.error = None;
        let (tx, gen, loc, ctx) = (self.list_tx.clone(), self.gen, self.loc.clone(), self.ctx.clone());
        self.search_cancel.store(true, Ordering::Relaxed);
        self.search_cancel = Arc::new(AtomicBool::new(false));
        let cancel = self.search_cancel.clone();
        self.refresh_git();
        if let Some(d) = loc.dir() {
            self.dir_mtime = std::fs::metadata(d).and_then(|m| m.modified()).ok();
            let d = d.to_path_buf();
            let ctx2 = ctx.clone();
            std::thread::spawn(move || {
                let _ = fsops::free_space(&d);
                ctx2.request_repaint();
            });
            self.free = fsops::free_space(loc.dir().unwrap());
        }
        std::thread::spawn(move || {
            let r = match &loc {
                Loc::Dir(d) => fsops::list(d),
                Loc::Trash => Ok(fsops::list_trash()),
                Loc::Search(root, q) => Ok(fsops::search(root, q, &cancel, 3000)),
            };
            let _ = tx.send((gen, r));
            ctx.request_repaint();
        });
    }

    fn refresh_git(&mut self) {
        self.git_at = Instant::now();
        let Some(d) = self.loc.dir().map(Path::to_path_buf) else {
            self.git = None;
            return;
        };
        let (tx, gen, ctx) = (self.git_tx.clone(), self.gen, self.ctx.clone());
        std::thread::spawn(move || {
            let _ = tx.send((gen, git::status(&d)));
            ctx.request_repaint();
        });
    }

    /// Run a git action in the background; the result comes back as a toast.
    fn git_action(&mut self, verb: &'static str, dir: PathBuf, f: impl FnOnce(&Path) -> Result<String, String> + Send + 'static) {
        if self.git_busy.is_some() {
            self.toast("git is still busy", true);
            return;
        }
        self.git_busy = Some(verb);
        let (tx, ctx) = (self.act_tx.clone(), self.ctx.clone());
        std::thread::spawn(move || {
            let _ = tx.send(f(&dir).map(|m| if m.is_empty() { format!("{verb}: done") } else { format!("{verb}: {}", m.lines().last().unwrap_or("")) }).map_err(|e| format!("{verb} failed: {e}")));
            ctx.request_repaint();
        });
    }

    fn git_mark(&self, e: &Entry) -> Option<git::Mark> {
        let g = self.git.as_ref()?;
        if !matches!(self.loc, Loc::Dir(_)) {
            return None;
        }
        g.marks.get(&e.name).copied()
    }

    /// paths of the selection relative to the repo root
    fn git_rel(&self) -> Option<(PathBuf, Vec<PathBuf>)> {
        let root = self.git.as_ref()?.root.clone();
        let rc = root.canonicalize().unwrap_or(root.clone());
        let files: Vec<PathBuf> = self.selected().iter().filter_map(|p| p.canonicalize().unwrap_or(p.clone()).strip_prefix(&rc).ok().map(Path::to_path_buf)).collect();
        (!files.is_empty()).then_some((root, files))
    }

    fn in_terminal(&self, dir: &Path, cmd: &str) {
        let line = format!("{} -e sh -c {}", terminal_cmd(), sh_quote(&format!("{cmd}; printf '\\n(press enter)'; read _")));
        let _ = std::process::Command::new("sh").arg("-c").arg(line).current_dir(dir).spawn();
    }

    // ── tabs ──
    fn new_tab(&mut self) {
        let cur = Tab { loc: self.loc.clone(), back: self.back.clone(), fwd: self.fwd.clone() };
        if self.tabs.is_empty() {
            self.tabs.push(cur.clone());
        } else {
            self.tabs[self.tab] = cur.clone();
        }
        self.tabs.insert(self.tab + 1, Tab { loc: self.loc.clone(), back: vec![], fwd: vec![] });
        self.tab += 1;
        self.back.clear();
        self.fwd.clear();
    }

    fn switch_tab(&mut self, to: usize) {
        if self.tabs.len() < 2 || to == self.tab || to >= self.tabs.len() {
            return;
        }
        self.tabs[self.tab] = Tab { loc: self.loc.clone(), back: self.back.clone(), fwd: self.fwd.clone() };
        self.tab = to;
        let t = self.tabs[to].clone();
        self.loc = t.loc;
        self.back = t.back;
        self.fwd = t.fwd;
        self.after_move(None);
    }

    fn close_tab(&mut self, i: usize) {
        if self.tabs.len() < 2 {
            return;
        }
        if i == self.tab {
            let next = if i + 1 < self.tabs.len() { i + 1 } else { i - 1 };
            self.switch_tab(next);
        }
        self.tabs.remove(i);
        if self.tab > i {
            self.tab -= 1;
        }
        if self.tabs.len() == 1 {
            self.tabs.clear();
            self.tab = 0;
        }
    }

    fn tab_title(loc: &Loc) -> String {
        match loc {
            Loc::Dir(d) if *d == home() => "Home".into(),
            Loc::Dir(d) => d.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "/".into()),
            Loc::Trash => "Trash".into(),
            Loc::Search(_, q) => format!("“{q}”"),
        }
    }

    fn tab_strip(&mut self, ui: &mut egui::Ui) {
        let t = theme();
        let mut switch = None;
        let mut close = None;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            let w = ((ui.available_width() - 30.0) / self.tabs.len() as f32 - 4.0).clamp(80.0, 200.0);
            for i in 0..self.tabs.len() {
                let loc = if i == self.tab { self.loc.clone() } else { self.tabs[i].loc.clone() };
                let title = Self::tab_title(&loc);
                let on = i == self.tab;
                let (r, resp) = ui.allocate_exact_size(vec2(w, 28.0), Sense::click());
                let p = ui.painter();
                p.rect_filled(r, 8.0, if on { Color32::from_rgb(30, 30, 37) } else if resp.hovered() { Color32::from_white_alpha(8) } else { Color32::TRANSPARENT });
                if on {
                    p.rect_filled(Rect::from_min_size(pos2(r.min.x + 10.0, r.max.y - 2.0), vec2(r.width() - 20.0, 2.0)), 1.0, t.accent);
                }
                let g = p.layout_no_wrap(title.clone(), FontId::proportional(12.5), if on { t.fg } else { t.dim });
                let clip = Rect::from_min_max(r.min + vec2(10.0, 0.0), r.max - vec2(24.0, 0.0));
                p.with_clip_rect(clip).galley(pos2(clip.min.x, r.center().y - g.size().y / 2.0), g, t.fg);
                let xr = Rect::from_center_size(pos2(r.max.x - 13.0, r.center().y), vec2(16.0, 16.0));
                let xh = resp.hovered() && ui.ctx().pointer_hover_pos().is_some_and(|p| xr.contains(p));
                if resp.hovered() || on {
                    p.text(xr.center(), Align2::CENTER_CENTER, "×", FontId::proportional(14.0), if xh { t.fg } else { t.dim });
                }
                if resp.clicked() {
                    if xh { close = Some(i) } else { switch = Some(i) }
                }
                if resp.middle_clicked() {
                    close = Some(i);
                }
                resp.on_hover_text(match &loc {
                    Loc::Dir(d) => d.display().to_string(),
                    _ => title,
                });
            }
            if ui.add(egui::Button::new("+").frame(false)).on_hover_text("New tab (Ctrl+T)").clicked() {
                self.new_tab();
            }
        });
        if let Some(i) = close {
            self.close_tab(i);
        } else if let Some(i) = switch {
            self.switch_tab(i);
        }
    }

    // ── preview panel ──
    fn preview_panel(&mut self, ui: &mut egui::Ui) {
        let t = theme();
        let sel: Vec<Entry> = self.shown.iter().map(|&i| &self.entries[i]).filter(|e| self.sel.contains(&e.path)).cloned().collect();
        let Some(e) = (if sel.len() == 1 { sel.into_iter().next() } else { None }) else {
            ui.add_space(30.0);
            ui.vertical_centered(|ui| {
                ui.label(RichText::new(if self.sel.len() > 1 { format!("{} selected", self.sel.len()) } else { "select a file to preview it".into() }).color(t.dim));
            });
            return;
        };
        let w = ui.available_width();
        // picture
        let (r, _) = ui.allocate_exact_size(vec2(w, 200.0), Sense::hover());
        ui.painter().rect_filled(r, 12.0, Color32::from_rgb(20, 20, 25));
        let mut drawn = false;
        if e.kind == Kind::Image {
            if let Some(tex) = self.want_thumb(&e) {
                let s = tex.size_vec2();
                let k = ((r.width() - 20.0) / s.x).min((r.height() - 20.0) / s.y);
                ui.painter().image(tex.id(), Rect::from_center_size(r.center(), s * k), Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
                drawn = true;
            }
        }
        if !drawn {
            let ir = Rect::from_center_size(r.center(), vec2(96.0, 96.0));
            if e.is_dir { draw_folder(ui.painter(), ir, t.accent, None, false) } else { draw_file(ui.painter(), ir, &e) }
        }
        ui.add_space(10.0);
        ui.label(RichText::new(&e.name).size(15.0).strong().color(t.fg));
        let mut rows: Vec<(&str, String)> = vec![("kind", if e.is_dir { "Folder".into() } else { e.kind.label().to_string() })];
        if !e.is_dir {
            rows.push(("size", fsops::human(e.size)));
        } else if let Ok(rd) = std::fs::read_dir(&e.path) {
            rows.push(("inside", format!("{} items", rd.count())));
        }
        rows.push(("modified", fmt_time(e.modified)));
        if let Ok(m) = std::fs::metadata(&e.path) {
            use std::os::unix::fs::PermissionsExt;
            rows.push(("permissions", format!("{:o}", m.permissions().mode() & 0o777)));
        }
        if let Some(m) = self.git_mark(&e) {
            rows.push(("git", m.words().into()));
        }
        egui::Grid::new("pv").num_columns(2).spacing([12.0, 4.0]).show(ui, |ui| {
            for (k, v) in rows {
                ui.label(RichText::new(k).size(12.0).color(t.dim));
                ui.label(RichText::new(v).size(12.5).color(t.fg));
                ui.end_row();
            }
        });
        // the start of text files
        if !e.is_dir && matches!(e.kind, Kind::Text | Kind::Code | Kind::Other) && e.size < 50_000_000 {
            if self.preview_text.as_ref().map(|(p, _)| p) != Some(&e.path) {
                let text = std::fs::File::open(&e.path).ok().and_then(|f| {
                    use std::io::Read;
                    let mut b = vec![];
                    f.take(12_000).read_to_end(&mut b).ok()?;
                    if b.contains(&0) {
                        return None;
                    }
                    Some(String::from_utf8_lossy(&b).lines().take(200).collect::<Vec<_>>().join("\n"))
                });
                self.preview_text = Some((e.path.clone(), text));
            }
            if let Some((_, Some(text))) = &self.preview_text {
                ui.add_space(10.0);
                egui::Frame::NONE.fill(Color32::from_rgb(18, 18, 22)).corner_radius(10).inner_margin(Margin::same(10)).show(ui, |ui| {
                    egui::ScrollArea::both().id_salt("pvtext").max_height(ui.available_height() - 10.0).show(ui, |ui| {
                        ui.label(RichText::new(text).monospace().size(11.5).color(Color32::from_gray(200)));
                    });
                });
            }
        }
    }

    fn go(&mut self, loc: Loc) {
        if loc == self.loc {
            return;
        }
        if let Loc::Dir(d) = &loc {
            if !d.is_dir() {
                self.toast(format!("{} isn't a folder", d.display()), true);
                return;
            }
        }
        let old = std::mem::replace(&mut self.loc, loc);
        // remember where we came from so going back re-selects it
        let came_from = old.dir().map(Path::to_path_buf);
        self.back.push(old);
        self.fwd.clear();
        self.after_move(came_from);
    }

    fn after_move(&mut self, select: Option<PathBuf>) {
        self.sel.clear();
        if let Some(p) = select {
            self.sel.insert(p);
        }
        self.cursor = None;
        self.anchor = None;
        if !matches!(self.loc, Loc::Search(..)) {
            self.filter.clear();
        }
        self.entries.clear();
        self.shown.clear();
        self.path_edit = None;
        self.opened = Instant::now();
        self.reload();
    }

    fn go_back(&mut self) {
        if let Some(l) = self.back.pop() {
            let from = self.loc.dir().map(Path::to_path_buf);
            self.fwd.push(std::mem::replace(&mut self.loc, l));
            self.after_move(from);
        }
    }

    fn go_fwd(&mut self) {
        if let Some(l) = self.fwd.pop() {
            self.back.push(std::mem::replace(&mut self.loc, l));
            self.after_move(None);
        }
    }

    fn go_up(&mut self) {
        let Some(d) = self.loc.dir() else {
            if let Loc::Search(root, _) = &self.loc {
                let r = root.clone();
                self.go(Loc::Dir(r));
            }
            return;
        };
        if let Some(parent) = d.parent().map(Path::to_path_buf) {
            self.go(Loc::Dir(parent));
        }
    }

    fn toast(&mut self, s: impl Into<String>, err: bool) {
        self.toasts.push((s.into(), Instant::now(), err));
        if self.toasts.len() > 3 {
            self.toasts.remove(0);
        }
    }

    fn resort(&mut self) {
        let f = self.filter.to_lowercase();
        let searching = matches!(self.loc, Loc::Search(..));
        let mut idx: Vec<usize> = (0..self.entries.len())
            .filter(|&i| {
                let e = &self.entries[i];
                (self.hidden || !e.hidden || searching) && (f.is_empty() || searching || e.name.to_lowercase().contains(&f)) && self.pick.as_ref().is_none_or(|p| p.accepts(e) && !(p.folder && !e.is_dir))
            })
            .collect();
        let (by, asc) = self.sort;
        let es = &self.entries;
        idx.sort_by(|&a, &b| {
            let (x, y) = (&es[a], &es[b]);
            let dirs = y.is_dir.cmp(&x.is_dir);
            if dirs != std::cmp::Ordering::Equal {
                return dirs;
            }
            let o = match by {
                SortBy::Name => natural(&x.name).cmp(&natural(&y.name)),
                SortBy::Size => x.size.cmp(&y.size),
                SortBy::Modified => x.modified.cmp(&y.modified),
                SortBy::Kind => x.kind.label().cmp(y.kind.label()).then_with(|| natural(&x.name).cmp(&natural(&y.name))),
            };
            if asc { o } else { o.reverse() }
        });
        self.shown = idx;
        self.dirty = false;
    }

    fn selected(&self) -> Vec<PathBuf> {
        // in display order
        self.shown.iter().map(|&i| &self.entries[i].path).filter(|p| self.sel.contains(*p)).cloned().collect()
    }

    fn entry_at(&self, row: usize) -> Option<&Entry> {
        self.shown.get(row).map(|&i| &self.entries[i])
    }

    /// picker: hand the paths back and quit
    fn choose(&mut self, paths: Vec<PathBuf>) {
        use std::io::Write;
        let mut out = std::io::stdout().lock();
        for p in &paths {
            let _ = writeln!(out, "{}", p.display());
        }
        let _ = out.flush();
        std::process::exit(0);
    }

    fn open(&mut self, e: &Entry) {
        if let Some(p) = self.pick.clone() {
            if !e.is_dir {
                match p.save {
                    Some(_) => {
                        if let Some(pk) = self.pick.as_mut() {
                            pk.save = Some(e.name.clone());
                        }
                    }
                    None if !p.folder => self.choose(vec![e.path.clone()]),
                    None => {}
                }
                return;
            }
        }
        if e.is_dir {
            if self.loc == Loc::Trash {
                return;
            }
            self.go(Loc::Dir(e.path.clone()));
            return;
        }
        if self.loc == Loc::Trash {
            self.toast("Restore it first to open it", true);
            return;
        }
        let prog = if e.kind == Kind::Image && cry_common::which("bleary") { "bleary" } else { "xdg-open" };
        match std::process::Command::new(prog).arg(&e.path).current_dir(e.path.parent().unwrap_or(Path::new("/"))).spawn() {
            Ok(_) => self.toast(format!("Opening {}", e.name), false),
            Err(err) => self.toast(format!("Couldn't open {}: {err}", e.name), true),
        }
    }

    fn run(&mut self, op: Op) {
        let prog = Arc::new(fsops::Progress { done: Default::default(), total: Default::default() });
        self.ops.push(Running { verb: op.verb(), prog: prog.clone(), started: Instant::now() });
        let ctx = self.ctx.clone();
        fsops::run(op, prog, self.done_tx.clone(), move || ctx.request_repaint());
    }

    fn copy(&mut self, cut: bool) {
        let s = self.selected();
        if s.is_empty() || self.loc == Loc::Trash {
            return;
        }
        // other apps can paste the files too
        let list: String = s.iter().map(|p| format!("{}\r\n", uri(p))).collect();
        let _ = cry_common::ipc::Client::call(&cry_common::ipc::Request::Clipboard { mime: "text/uri-list".into(), path: String::new(), text: list });
        self.toast(format!("{} {} {}", if cut { "Cut" } else { "Copied" }, s.len(), if s.len() == 1 { "item" } else { "items" }), false);
        self.clip = Some((s, cut));
    }

    fn paste(&mut self) {
        let (Some((files, cut)), Some(dir)) = (self.clip.clone(), self.loc.dir().map(Path::to_path_buf)) else { return };
        if cut {
            self.clip = None;
            self.run(Op::Move(files, dir));
        } else {
            self.run(Op::Copy(files, dir));
        }
    }

    fn trash_selected(&mut self, forever: bool) {
        let s = self.selected();
        if s.is_empty() {
            return;
        }
        if forever || self.loc == Loc::Trash {
            self.dialog = Some(Dialog::ConfirmDelete(s));
        } else {
            self.run(Op::Trash(s));
        }
    }

    fn select_row(&mut self, row: usize, ctrl: bool, shift: bool) {
        let Some(e) = self.entry_at(row) else { return };
        let p = e.path.clone();
        if shift {
            let a = self.anchor.unwrap_or(row);
            if !ctrl {
                self.sel.clear();
            }
            for r in a.min(row)..=a.max(row) {
                if let Some(e) = self.entry_at(r) {
                    self.sel.insert(e.path.clone());
                }
            }
        } else if ctrl {
            if !self.sel.remove(&p) {
                self.sel.insert(p);
            }
            self.anchor = Some(row);
        } else {
            self.sel.clear();
            self.sel.insert(p);
            self.anchor = Some(row);
        }
        self.cursor = Some(row);
    }

    fn poll(&mut self) {
        while let Ok((gen, r)) = self.list_rx.try_recv() {
            if gen != self.gen {
                continue;
            }
            self.loading = false;
            match r {
                Ok(v) => {
                    self.entries = v;
                    self.dirty = true;
                }
                Err(e) => self.error = Some(e),
            }
        }
        while let Ok(d) = self.done_rx.try_recv() {
            if !self.ops.is_empty() {
                self.ops.remove(0);
            }
            match d {
                fsops::Done::Ok { msg, undo } => {
                    let has_undo = undo.is_some();
                    if undo.is_some() {
                        self.undo = undo;
                    }
                    self.toast(if has_undo { format!("{msg} · Ctrl+Z to undo") } else { msg }, false);
                }
                fsops::Done::Err(e) => self.toast(e, true),
            }
            self.reload_keep();
        }
        while let Ok((gen, info)) = self.git_rx.try_recv() {
            if gen == self.gen {
                self.git = info;
            }
        }
        while let Ok(r) = self.act_rx.try_recv() {
            self.git_busy = None;
            match r {
                Ok(m) => self.toast(m, false),
                Err(e) => self.toast(e, true),
            }
            self.reload_keep();
        }
        if self.git.is_some() && self.git_at.elapsed() > Duration::from_secs(3) {
            self.refresh_git();
        }
        while let Ok((p, img)) = self.thumb_rx.try_recv() {
            self.thumb_jobs -= 1;
            let tex = img.map(|i| self.ctx.load_texture(format!("t:{}", p.display()), i, TextureOptions::LINEAR));
            self.thumbs.insert(p, tex);
        }
        // the folder changed on disk
        if self.checked_at.elapsed() > Duration::from_millis(1200) {
            self.checked_at = Instant::now();
            if let Some(d) = self.loc.dir() {
                let m = std::fs::metadata(d).and_then(|m| m.modified()).ok();
                if m != self.dir_mtime && !self.loading {
                    self.reload_keep();
                }
            }
            if self.drives_at.elapsed() > Duration::from_secs(4) {
                self.drives_at = Instant::now();
                self.places = places();
            }
        }
    }

    /// Re-list without losing the selection.
    fn reload_keep(&mut self) {
        let keep = self.sel.clone();
        self.reload();
        self.sel = keep;
    }

    fn want_thumb(&mut self, e: &Entry) -> Option<TextureHandle> {
        if let Some(t) = self.thumbs.get(&e.path) {
            return t.clone();
        }
        if self.thumb_jobs >= 3 || e.size > 80 << 20 {
            return None;
        }
        self.thumb_jobs += 1;
        self.thumbs.insert(e.path.clone(), None);
        let (tx, p, cache, ctx) = (self.thumb_tx.clone(), e.path.clone(), thumb_cache(&e.path, e), self.ctx.clone());
        std::thread::spawn(move || {
            let img = make_thumb(&p, &cache);
            let _ = tx.send((p, img));
            ctx.request_repaint();
        });
        None
    }

    fn keys(&mut self, ctx: &egui::Context) {
        if self.dialog.is_some() || self.path_edit.is_some() {
            return;
        }
        let typing = ctx.memory(|m| m.focused().is_some());
        let (keys, m) = ctx.input(|i| {
            (
                i.events
                    .iter()
                    .filter_map(|e| match e {
                        egui::Event::Key { key, pressed: true, .. } => Some(*key),
                        _ => None,
                    })
                    .collect::<Vec<_>>(),
                i.modifiers,
            )
        });
        let n = self.shown.len();
        for k in keys {
            let ctrl = m.ctrl || m.command;
            if typing && !matches!(k, Key::Escape | Key::Enter | Key::ArrowDown) {
                continue;
            }
            match k {
                Key::Escape => {
                    if typing {
                        ctx.memory_mut(|m| m.surrender_focus(egui::Id::new("filter")));
                    } else if !self.filter.is_empty() {
                        self.filter.clear();
                        self.dirty = true;
                    } else {
                        self.sel.clear();
                    }
                }
                Key::Enter if typing => {
                    // search everything below this folder
                    if let (Some(d), false) = (self.loc.dir().map(Path::to_path_buf), self.filter.trim().is_empty()) {
                        let q = self.filter.trim().to_string();
                        self.go(Loc::Search(d, q.clone()));
                        self.filter = q;
                    }
                    ctx.memory_mut(|m| m.surrender_focus(egui::Id::new("filter")));
                }
                Key::ArrowDown if typing => ctx.memory_mut(|m| m.surrender_focus(egui::Id::new("filter"))),
                Key::Enter if self.pick.is_some() => {
                    let s: Vec<Entry> = self.shown.iter().map(|&i| self.entries[i].clone()).filter(|e| self.sel.contains(&e.path)).collect();
                    let files: Vec<PathBuf> = s.iter().filter(|e| !e.is_dir).map(|e| e.path.clone()).collect();
                    if s.len() == 1 && s[0].is_dir && !self.pick.as_ref().unwrap().folder {
                        self.open(&s[0]);
                    } else if self.pick.as_ref().unwrap().save.is_some() {
                        self.pick_confirm();
                    } else if !files.is_empty() {
                        self.choose(files);
                    } else {
                        self.pick_confirm();
                    }
                }
                Key::Enter => {
                    let s: Vec<Entry> = self.shown.iter().map(|&i| self.entries[i].clone()).filter(|e| self.sel.contains(&e.path)).collect();
                    if s.len() == 1 {
                        self.open(&s[0]);
                    } else {
                        for e in s.iter().filter(|e| !e.is_dir) {
                            self.open(e);
                        }
                    }
                }
                Key::Backspace => self.go_up(),
                Key::ArrowUp if m.alt => self.go_up(),
                Key::ArrowLeft if m.alt => self.go_back(),
                Key::ArrowRight if m.alt => self.go_fwd(),
                Key::ArrowUp | Key::ArrowDown | Key::ArrowLeft | Key::ArrowRight if n > 0 => {
                    let step = match (k, self.view) {
                        (Key::ArrowUp, View::Grid) => -(self.cols as isize),
                        (Key::ArrowDown, View::Grid) => self.cols as isize,
                        (Key::ArrowUp, _) | (Key::ArrowLeft, _) => -1,
                        _ => 1,
                    };
                    if self.view == View::List && matches!(k, Key::ArrowLeft | Key::ArrowRight) {
                        continue;
                    }
                    let cur = self.cursor.map(|c| c as isize).unwrap_or(-step.signum().min(0));
                    let next = (cur + step).clamp(0, n as isize - 1) as usize;
                    self.select_row(next, false, m.shift);
                    self.scroll_to = Some(next);
                }
                Key::Home if n > 0 => {
                    self.select_row(0, false, m.shift);
                    self.scroll_to = Some(0);
                }
                Key::End if n > 0 => {
                    self.select_row(n - 1, false, m.shift);
                    self.scroll_to = Some(n - 1);
                }
                Key::A if ctrl => self.sel = self.shown.iter().map(|&i| self.entries[i].path.clone()).collect(),
                Key::C if ctrl => self.copy(false),
                Key::X if ctrl => self.copy(true),
                Key::V if ctrl => self.paste(),
                Key::Z if ctrl => {
                    if let Some(u) = self.undo.take() {
                        self.run(Op::Restore(u.into_iter().map(|t| t.path).collect()));
                    }
                }
                Key::H if ctrl => {
                    self.hidden = !self.hidden;
                    self.dirty = true;
                    self.toast(if self.hidden { "Showing hidden files" } else { "Hiding hidden files" }, false);
                }
                Key::L if ctrl => self.path_edit = Some(self.loc.dir().map(|d| d.display().to_string()).unwrap_or_default()),
                Key::F if ctrl => self.focus_filter = true,
                Key::N if ctrl && m.shift => self.dialog = Some(Dialog::NewFolder("New folder".into())),
                Key::Num1 if ctrl => self.view = View::Grid,
                Key::Num2 if ctrl => self.view = View::List,
                Key::F5 => self.reload_keep(),
                Key::F3 => self.preview = !self.preview,
                Key::T if ctrl => self.new_tab(),
                Key::W if ctrl => {
                    let i = self.tab;
                    self.close_tab(i);
                }
                Key::Tab if ctrl && !self.tabs.is_empty() => {
                    let n = self.tabs.len();
                    let to = if m.shift { (self.tab + n - 1) % n } else { (self.tab + 1) % n };
                    self.switch_tab(to);
                }
                Key::F2 => {
                    if let [p] = self.selected().as_slice() {
                        let name = p.file_name().unwrap_or_default().to_string_lossy().to_string();
                        self.dialog = Some(Dialog::Rename(p.clone(), name));
                    }
                }
                Key::Delete => self.trash_selected(m.shift),
                _ => {}
            }
        }
        // type-ahead: plain letters jump to the first match
        if !typing && !m.ctrl && !m.alt && !m.command {
            let text: String = ctx.input(|i| i.events.iter().filter_map(|e| if let egui::Event::Text(t) = e { Some(t.clone()) } else { None }).collect());
            let text = text.trim().to_lowercase();
            if !text.is_empty() {
                if let Some(row) = self.shown.iter().position(|&i| self.entries[i].name.to_lowercase().starts_with(&text)) {
                    self.select_row(row, false, false);
                    self.scroll_to = Some(row);
                }
            }
        }
    }

    // ───────────── drawing ─────────────

    fn toolbar(&mut self, ui: &mut egui::Ui) {
        let t = theme();
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            let nav = |ui: &mut egui::Ui, id: &str, enabled: bool, draw: &dyn Fn(&egui::Painter, Rect, Color32)| -> bool {
                let (r, resp) = ui.allocate_exact_size(vec2(32.0, 32.0), if enabled { Sense::click() } else { Sense::hover() });
                let h = ui.ctx().animate_bool_with_time(egui::Id::new(("nav", id)), resp.hovered() && enabled, 0.1);
                ui.painter().rect_filled(r, 16.0, Color32::from_white_alpha((h * 20.0) as u8));
                draw(ui.painter(), r.shrink(10.0), if enabled { t.fg } else { t.dim.gamma_multiply(0.5) });
                resp.clicked()
            };
            if nav(ui, "back", !self.back.is_empty(), &|p, r, c| {
                p.line(vec![pos2(r.center().x + 2.0, r.top()), pos2(r.left() + 2.0, r.center().y), pos2(r.center().x + 2.0, r.bottom())], Stroke::new(2.0, c));
            }) {
                self.go_back();
            }
            if nav(ui, "fwd", !self.fwd.is_empty(), &|p, r, c| {
                p.line(vec![pos2(r.center().x - 2.0, r.top()), pos2(r.right() - 2.0, r.center().y), pos2(r.center().x - 2.0, r.bottom())], Stroke::new(2.0, c));
            }) {
                self.go_fwd();
            }
            let can_up = self.loc.dir().is_some_and(|d| d.parent().is_some());
            if nav(ui, "up", can_up, &|p, r, c| {
                p.line(vec![pos2(r.left(), r.center().y + 1.0), pos2(r.center().x, r.top() + 1.0), pos2(r.right(), r.center().y + 1.0)], Stroke::new(2.0, c));
                p.line_segment([pos2(r.center().x, r.top() + 1.0), pos2(r.center().x, r.bottom())], Stroke::new(2.0, c));
            }) {
                self.go_up();
            }
            ui.add_space(6.0);

            // breadcrumb / path field
            let narrow = ui.ctx().content_rect().width() < 760.0;
            let tiny = ui.ctx().content_rect().width() < 480.0;
            let search_w = if narrow { 120.0 } else { 210.0 };
            let right_w = search_w + if tiny { 64.0 } else { 132.0 };
            let w = (ui.available_width() - right_w).max(60.0);
            let (crumb, _) = ui.allocate_exact_size(vec2(w, 34.0), Sense::hover());
            ui.painter().rect_filled(crumb, 17.0, Color32::from_white_alpha(9));
            ui.painter().rect_stroke(crumb, 17.0, Stroke::new(1.0, Color32::from_white_alpha(12)), StrokeKind::Inside);
            if let Some(text) = &mut self.path_edit {
                let mut child = ui.new_child(egui::UiBuilder::new().max_rect(crumb.shrink2(vec2(14.0, 6.0))));
                let r = child.add(egui::TextEdit::singleline(text).frame(egui::Frame::NONE).desired_width(f32::INFINITY).font(FontId::proportional(14.0)).id(egui::Id::new("pathedit")));
                r.request_focus();
                if r.lost_focus() {
                    let go = child.input(|i| i.key_pressed(Key::Enter));
                    let p = PathBuf::from(text.replace('~', &home().to_string_lossy()));
                    self.path_edit = None;
                    if go {
                        if p.is_file() {
                            if let Some(e) = fsops::entry(p) {
                                self.open(&e);
                            }
                        } else {
                            self.go(Loc::Dir(p));
                        }
                    }
                }
            } else {
                let segs: Vec<(String, Option<PathBuf>)> = match &self.loc {
                    Loc::Trash => vec![("Trash".into(), None)],
                    Loc::Search(root, q) => vec![(short(root), Some(root.clone())), (format!("“{q}”"), None)],
                    Loc::Dir(d) => {
                        let h = home();
                        let mut v = vec![];
                        let mut acc = PathBuf::new();
                        let (start, rest) = match d.strip_prefix(&h) {
                            Ok(r) => {
                                acc = h.clone();
                                (vec![("Home".to_string(), Some(h.clone()))], r.to_path_buf())
                            }
                            Err(_) => {
                                acc.push("/");
                                (vec![("/".to_string(), Some(PathBuf::from("/")))], d.strip_prefix("/").unwrap_or(d).to_path_buf())
                            }
                        };
                        v.extend(start);
                        for c in rest.components() {
                            acc.push(c);
                            v.push((c.as_os_str().to_string_lossy().to_string(), Some(acc.clone())));
                        }
                        v
                    }
                };
                let mut x = crumb.min.x + 12.0;
                let n = segs.len();
                // drop leading parts that don't fit
                let widths: Vec<f32> = segs.iter().map(|(s, _)| ui.painter().layout_no_wrap(s.clone(), FontId::proportional(14.0), t.fg).size().x + 22.0).collect();
                let mut first = 0;
                while first + 1 < n && widths[first..].iter().sum::<f32>() > crumb.width() - 60.0 {
                    first += 1;
                }
                if first > 0 {
                    ui.painter().text(pos2(x, crumb.center().y), Align2::LEFT_CENTER, "…", FontId::proportional(14.0), t.dim);
                    x += 18.0;
                }
                for (i, (s, p)) in segs.iter().enumerate().skip(first) {
                    let last = i == n - 1;
                    let r = Rect::from_min_size(pos2(x, crumb.min.y + 4.0), vec2(widths[i] - 12.0, 26.0));
                    let resp = ui.interact(r, egui::Id::new(("crumb", i)), Sense::click());
                    if resp.hovered() && !last {
                        ui.painter().rect_filled(r, 13.0, Color32::from_white_alpha(16));
                    }
                    ui.painter().text(r.center(), Align2::CENTER_CENTER, s, FontId::proportional(14.0), if last { t.fg } else { t.dim });
                    if resp.clicked() && !last {
                        if let Some(p) = p {
                            self.go(Loc::Dir(p.clone()));
                        }
                    }
                    if let (Some(p), Some(_)) = (p, &self.drag) {
                        if resp.hovered() {
                            self.drop_on = Some(p.clone());
                            ui.painter().rect_stroke(r, 13.0, Stroke::new(1.5, t.accent), StrokeKind::Inside);
                        }
                    }
                    x = r.max.x + 2.0;
                    if !last {
                        ui.painter().text(pos2(x + 3.0, crumb.center().y), Align2::CENTER_CENTER, "›", FontId::proportional(15.0), t.dim.gamma_multiply(0.7));
                        x += 8.0;
                    }
                }
                // clicking the empty part edits the path
                let rest = Rect::from_min_max(pos2(x, crumb.min.y), crumb.max);
                if rest.width() > 10.0 && ui.interact(rest, egui::Id::new("crumb-rest"), Sense::click()).clicked() {
                    self.path_edit = Some(self.loc.dir().map(|d| d.display().to_string()).unwrap_or_default());
                }
            }

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                // menu
                let (mr, mresp) = ui.allocate_exact_size(vec2(32.0, 32.0), Sense::click());
                if mresp.hovered() {
                    ui.painter().rect_filled(mr, 16.0, Color32::from_white_alpha(20));
                }
                for i in -1..=1 {
                    ui.painter().circle_filled(mr.center() + vec2(i as f32 * 5.0, 0.0), 1.8, t.fg);
                }
                egui::Popup::menu(&mresp).show(|ui| {
                    ui.set_min_width(210.0);
                    let in_dir = self.loc.dir().is_some();
                    if ui.add_enabled(in_dir, egui::Button::new("New folder").shortcut_text("Ctrl+Shift+N")).clicked() {
                        self.dialog = Some(Dialog::NewFolder("New folder".into()));
                    }
                    if ui.add_enabled(in_dir, egui::Button::new("New empty file")).clicked() {
                        self.dialog = Some(Dialog::NewFile("Untitled.txt".into()));
                    }
                    if ui.add_enabled(in_dir && self.clip.is_some(), egui::Button::new("Paste").shortcut_text("Ctrl+V")).clicked() {
                        self.paste();
                    }
                    ui.separator();
                    if ui.add_enabled(in_dir, egui::Button::new("Open terminal here")).clicked() {
                        self.terminal_here();
                    }
                    if ui.add_enabled(in_dir, egui::Button::new("Bookmark this folder")).clicked() {
                        self.bookmark();
                    }
                    ui.separator();
                    if ui.add(egui::Button::selectable(self.hidden, "Show hidden files").shortcut_text("Ctrl+H")).clicked() {
                        self.hidden = !self.hidden;
                        self.dirty = true;
                    }
                    if ui.add(egui::Button::selectable(self.view == View::List, "List view").shortcut_text("Ctrl+2")).clicked() {
                        self.view = if self.view == View::List { View::Grid } else { View::List };
                    }
                    ui.menu_button("Sort by", |ui| {
                        for (by, name) in [(SortBy::Name, "Name"), (SortBy::Modified, "Modified"), (SortBy::Size, "Size"), (SortBy::Kind, "Type")] {
                            if ui.add(egui::Button::selectable(self.sort.0 == by, name)).clicked() {
                                self.sort = (by, if self.sort.0 == by { !self.sort.1 } else { by == SortBy::Name || by == SortBy::Kind });
                                self.dirty = true;
                            }
                        }
                        ui.separator();
                        if ui.add(egui::Button::selectable(!self.sort.1, "Reversed")).clicked() {
                            self.sort.1 = !self.sort.1;
                            self.dirty = true;
                        }
                    });
                    if self.loc == Loc::Trash && ui.button("Empty the trash").clicked() {
                        self.dialog = Some(Dialog::ConfirmDelete(vec![]));
                    }
                });
                // grid / list (in the menu when the window is tiny)
                for (v, id) in if tiny { vec![] } else { vec![(View::List, "list"), (View::Grid, "grid")] } {
                    let (r, resp) = ui.allocate_exact_size(vec2(32.0, 32.0), Sense::click());
                    let on = self.view == v;
                    if on {
                        ui.painter().rect_filled(r, 16.0, t.accent.gamma_multiply(0.25));
                    } else if resp.hovered() {
                        ui.painter().rect_filled(r, 16.0, Color32::from_white_alpha(20));
                    }
                    let c = if on { t.accent } else { t.fg };
                    let g = r.shrink(10.0);
                    if v == View::Grid {
                        for (dx, dy) in [(0.0, 0.0), (1.0, 0.0), (0.0, 1.0), (1.0, 1.0)] {
                            ui.painter().rect_filled(Rect::from_min_size(g.min + vec2(dx * 7.0, dy * 7.0), vec2(5.0, 5.0)), 1.5, c);
                        }
                    } else {
                        for i in 0..3 {
                            ui.painter().line_segment([pos2(g.left(), g.top() + 1.0 + i as f32 * 5.0), pos2(g.right(), g.top() + 1.0 + i as f32 * 5.0)], Stroke::new(1.8, c));
                        }
                    }
                    if resp.on_hover_text(if v == View::Grid { "Grid (Ctrl+1)" } else { "List (Ctrl+2)" }).clicked() {
                        self.view = v;
                    }
                    let _ = id;
                }
                ui.add_space(6.0);
                // search
                let (sr, _) = ui.allocate_exact_size(vec2(search_w, 34.0), Sense::hover());
                let focused = ui.ctx().memory(|m| m.has_focus(egui::Id::new("filter")));
                ui.painter().rect_filled(sr, 17.0, Color32::from_white_alpha(if focused { 16 } else { 9 }));
                ui.painter().rect_stroke(sr, 17.0, Stroke::new(1.0, if focused { t.accent.gamma_multiply(0.7) } else { Color32::from_white_alpha(12) }), StrokeKind::Inside);
                let gl = Rect::from_center_size(pos2(sr.min.x + 18.0, sr.center().y), vec2(12.0, 12.0));
                ui.painter().circle_stroke(gl.center() - vec2(1.5, 1.5), 4.5, Stroke::new(1.5, t.dim));
                ui.painter().line_segment([gl.center() + vec2(2.0, 2.0), gl.max + vec2(1.0, 1.0)], Stroke::new(1.5, t.dim));
                let mut child = ui.new_child(egui::UiBuilder::new().max_rect(Rect::from_min_max(pos2(sr.min.x + 32.0, sr.min.y + 7.0), pos2(sr.max.x - 12.0, sr.max.y - 6.0))));
                let r = child.add(egui::TextEdit::singleline(&mut self.filter).frame(egui::Frame::NONE).hint_text(if narrow { "Filter" } else { "Filter · Enter searches inside" }).desired_width(f32::INFINITY).id(egui::Id::new("filter")));
                if self.focus_filter {
                    r.request_focus();
                    self.focus_filter = false;
                }
                if r.changed() {
                    self.dirty = true;
                    if self.filter.is_empty() {
                        if let Loc::Search(root, _) = &self.loc {
                            let root = root.clone();
                            self.go(Loc::Dir(root));
                        }
                    }
                }
            });
        });
    }

    fn sidebar(&mut self, ui: &mut egui::Ui) {
        let t = theme();
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.add_space(8.0);
            ui.label(RichText::new("puddle").size(17.0).strong().color(t.fg));
        });
        ui.add_space(10.0);
        let mut go = None;
        let mut drop_target = None;
        let n_places = self.places.len();
        for i in 0..n_places {
            let (name, loc, glyph) = (self.places[i].name.clone(), self.places[i].loc.clone(), self.places[i].glyph);
            if matches!(glyph, Glyph::Trash | Glyph::Root) && i > 0 && !matches!(self.places[i - 1].glyph, Glyph::Trash | Glyph::Root) {
                ui.add_space(8.0);
                let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
                ui.painter().line_segment([pos2(r.min.x + 10.0, r.center().y), pos2(r.max.x - 10.0, r.center().y)], Stroke::new(1.0, Color32::from_white_alpha(14)));
                ui.add_space(8.0);
            }
            let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 32.0), Sense::click());
            let cur = self.loc == loc || matches!((&self.loc, &loc), (Loc::Search(a, _), Loc::Dir(b)) if a == b);
            let hov = ui.ctx().animate_bool_with_time(egui::Id::new(("place", i)), resp.hovered() || cur, 0.12);
            if cur {
                ui.painter().rect_filled(r, 9.0, t.accent.gamma_multiply(0.2));
                ui.painter().rect_filled(Rect::from_min_size(pos2(r.min.x, r.center().y - 8.0), vec2(3.0, 16.0)), 1.5, t.accent);
            } else if hov > 0.0 {
                ui.painter().rect_filled(r, 9.0, Color32::from_white_alpha((hov * 12.0) as u8));
            }
            let dragging_here = self.drag.is_some() && resp.hovered() && loc.dir().is_some();
            if dragging_here {
                ui.painter().rect_stroke(r, 9.0, Stroke::new(1.5, t.accent), StrokeKind::Inside);
                drop_target = loc.dir().map(Path::to_path_buf);
            }
            let c = if cur { t.accent } else { t.fg.gamma_multiply(0.85) };
            draw_glyph(ui.painter(), Rect::from_center_size(pos2(r.min.x + 22.0, r.center().y), vec2(15.0, 15.0)), glyph, c);
            ui.painter().text(pos2(r.min.x + 42.0, r.center().y), Align2::LEFT_CENTER, &name, FontId::proportional(14.0), if cur { t.fg } else { t.fg.gamma_multiply(0.85) });
            if glyph == Glyph::Trash {
                let n = cry_common::trash::dir().join("info").read_dir().map(|r| r.count()).unwrap_or(0);
                if n > 0 {
                    ui.painter().text(pos2(r.max.x - 12.0, r.center().y), Align2::RIGHT_CENTER, n.to_string(), FontId::proportional(12.0), t.dim);
                }
            }
            if resp.clicked() {
                go = Some(loc);
            }
        }
        if drop_target.is_some() {
            self.drop_on = drop_target;
        }
        // free space at the bottom
        if let Some((free, size)) = self.free {
            let r = Rect::from_min_max(pos2(ui.max_rect().min.x + 10.0, ui.max_rect().max.y - 46.0), pos2(ui.max_rect().max.x - 10.0, ui.max_rect().max.y - 10.0));
            let used = 1.0 - free as f32 / size.max(1) as f32;
            ui.painter().text(r.left_top(), Align2::LEFT_TOP, format!("{} free of {}", fsops::human(free), fsops::human(size)), FontId::proportional(12.0), t.dim);
            let bar = Rect::from_min_size(pos2(r.min.x, r.min.y + 22.0), vec2(r.width(), 5.0));
            ui.painter().rect_filled(bar, 2.5, Color32::from_white_alpha(16));
            let col = if used > 0.9 { Color32::from_rgb(255, 100, 100) } else { t.accent };
            ui.painter().rect_filled(Rect::from_min_size(bar.min, vec2(bar.width() * used, 5.0)), 2.5, col);
        }
        if let Some(l) = go {
            self.go(l);
        }
    }

    fn item_menu(&mut self, ui: &mut egui::Ui, e: &Entry) {
        ui.set_min_width(220.0);
        let many = self.sel.len() > 1;
        if self.loc == Loc::Trash {
            if ui.button("Restore").clicked() {
                let s = self.selected();
                self.run(Op::Restore(s));
                ui.close();
            }
            if ui.button("Delete for good").clicked() {
                self.trash_selected(true);
                ui.close();
            }
            return;
        }
        if ui.add(egui::Button::new(if e.is_dir { "Open" } else { "Open" }).shortcut_text("Enter")).clicked() {
            self.open(e);
            ui.close();
        }
        if !e.is_dir && ui.button("Open with…").clicked() {
            self.dialog = Some(Dialog::OpenWith(self.selected()));
            ui.close();
        }
        if e.is_dir && ui.button("Open terminal here").clicked() {
            let _ = std::process::Command::new("sh").arg("-c").arg(terminal_cmd()).current_dir(&e.path).spawn();
            ui.close();
        }
        if let Loc::Search(..) = self.loc {
            if ui.button("Show in folder").clicked() {
                if let Some(d) = e.path.parent() {
                    let (d, p) = (d.to_path_buf(), e.path.clone());
                    self.go(Loc::Dir(d));
                    self.sel.insert(p);
                }
                ui.close();
            }
        }
        if self.git.is_some() {
            let mark = self.git_mark(e);
            ui.menu_button("Git", |ui| {
                ui.set_min_width(200.0);
                if let Some(m) = mark {
                    ui.label(RichText::new(m.words()).small().color(Color32::from_gray(140)));
                }
                if ui.button("Stage").clicked() {
                    if let Some((root, f)) = self.git_rel() {
                        self.git_action("stage", root, move |r| git::stage(r, &f));
                    }
                    ui.close();
                }
                if ui.button("Unstage").clicked() {
                    if let Some((root, f)) = self.git_rel() {
                        self.git_action("unstage", root, move |r| git::unstage(r, &f));
                    }
                    ui.close();
                }
                if ui.add_enabled(!matches!(mark, Some(git::Mark::Untracked) | Some(git::Mark::Ignored) | None), egui::Button::new("Discard changes…")).clicked() {
                    self.dialog = Some(Dialog::ConfirmDiscard(self.selected()));
                    ui.close();
                }
                ui.separator();
                if ui.button("Show changes").clicked() {
                    if let Some((root, f)) = self.git_rel() {
                        let files = f.iter().map(|p| sh_quote(&p.to_string_lossy())).collect::<Vec<_>>().join(" ");
                        self.in_terminal(&root, &format!("git -c color.ui=always diff HEAD -- {files} | less -R"));
                    }
                    ui.close();
                }
                if ui.button("History").clicked() {
                    if let Some((root, f)) = self.git_rel() {
                        let files = f.iter().map(|p| sh_quote(&p.to_string_lossy())).collect::<Vec<_>>().join(" ");
                        self.in_terminal(&root, &format!("git -c color.ui=always log --follow --stat -- {files} | less -R"));
                    }
                    ui.close();
                }
            });
        }
        ui.separator();
        if ui.add(egui::Button::new("Cut").shortcut_text("Ctrl+X")).clicked() {
            self.copy(true);
            ui.close();
        }
        if ui.add(egui::Button::new("Copy").shortcut_text("Ctrl+C")).clicked() {
            self.copy(false);
            ui.close();
        }
        if e.is_dir && self.clip.is_some() && ui.button("Paste into this folder").clicked() {
            if let Some((files, cut)) = self.clip.clone() {
                if cut {
                    self.clip = None;
                }
                self.run(if cut { Op::Move(files, e.path.clone()) } else { Op::Copy(files, e.path.clone()) });
            }
            ui.close();
        }
        if ui.button("Copy path").clicked() {
            let text = self.selected().iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join("\n");
            ui.ctx().copy_text(text.clone());
            let _ = cry_common::ipc::Client::call(&cry_common::ipc::Request::Clipboard { mime: "text/plain".into(), path: String::new(), text });
            self.toast("Path copied", false);
            ui.close();
        }
        ui.separator();
        if !many && ui.add(egui::Button::new("Rename…").shortcut_text("F2")).clicked() {
            self.dialog = Some(Dialog::Rename(e.path.clone(), e.name.clone()));
            ui.close();
        }
        if !e.is_dir && e.kind == Kind::Archive && ui.button("Extract here").clicked() {
            self.run(Op::Extract(e.path.clone()));
            ui.close();
        }
        if ui.button("Compress to .tar.gz").clicked() {
            let s = self.selected();
            if let Some(dir) = e.path.parent() {
                let base = if many { "Archive".to_string() } else { e.name.clone() };
                let out = fsops::free_name(dir, &format!("{base}.tar.gz"));
                self.run(Op::Compress(s, out));
            }
            ui.close();
        }
        if !e.is_dir && e.kind == Kind::Image && ui.button("Set as wallpaper").clicked() {
            let mut cfg = cry_common::config::Config::load().unwrap_or_default();
            cfg.look.wallpaper = e.path.to_string_lossy().into();
            match cfg.save() {
                Ok(_) => self.toast("Set as wallpaper", false),
                Err(err) => self.toast(format!("Couldn't set the wallpaper: {err}"), true),
            }
            ui.close();
        }
        ui.separator();
        if ui.add(egui::Button::new(RichText::new("Move to trash").color(Color32::from_rgb(255, 130, 140))).shortcut_text("Delete")).clicked() {
            self.trash_selected(false);
            ui.close();
        }
        if ui.button("Properties").clicked() {
            let slot = Arc::new(Mutex::new(None));
            if e.is_dir {
                let (s2, p, ctx) = (slot.clone(), e.path.clone(), ui.ctx().clone());
                std::thread::spawn(move || {
                    *s2.lock().unwrap() = Some(fsops::du(&p));
                    ctx.request_repaint();
                });
            } else {
                *slot.lock().unwrap() = Some((e.size, 1));
            }
            self.dialog = Some(Dialog::Props(e.clone(), slot));
            ui.close();
        }
    }

    fn terminal_here(&mut self) {
        if let Some(d) = self.loc.dir() {
            let _ = std::process::Command::new("sh").arg("-c").arg(terminal_cmd()).current_dir(d).spawn();
        }
    }

    fn bookmark(&mut self) {
        let Some(d) = self.loc.dir().map(Path::to_path_buf) else { return };
        let f = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).unwrap_or_else(|| home().join(".config")).join("gtk-3.0/bookmarks");
        let mut text = std::fs::read_to_string(&f).unwrap_or_default();
        let line = uri(&d);
        if text.lines().any(|l| l.split(' ').next() == Some(line.as_str())) {
            self.toast("Already bookmarked", false);
            return;
        }
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        text.push_str(&line);
        text.push('\n');
        if let Some(p) = f.parent() {
            let _ = std::fs::create_dir_all(p);
        }
        match std::fs::write(&f, text) {
            Ok(()) => {
                self.places = places();
                self.toast("Bookmarked", false);
            }
            Err(e) => self.toast(format!("Couldn't save the bookmark: {e}"), true),
        }
    }

    fn files(&mut self, ui: &mut egui::Ui) {
        let t = theme();
        if self.dirty {
            self.resort();
        }
        let area = ui.max_rect();
        if let Some(e) = &self.error {
            ui.painter().text(area.center() - vec2(0.0, 12.0), Align2::CENTER_CENTER, "Can't open this folder", FontId::proportional(18.0), t.fg);
            ui.painter().text(area.center() + vec2(0.0, 14.0), Align2::CENTER_CENTER, e, FontId::proportional(13.0), t.dim);
            return;
        }
        if self.shown.is_empty() && !self.loading {
            let (big, small) = match (&self.loc, self.filter.is_empty()) {
                (Loc::Trash, _) => ("The trash is empty", "Things you delete wait here until you empty it"),
                (Loc::Search(..), _) => ("Nothing found", "Try another name"),
                (_, false) => ("Nothing matches", "Press Enter to search inside every folder below"),
                _ => ("This folder is empty", "Drop files here, or right-click for a new folder"),
            };
            draw_folder(ui.painter(), Rect::from_center_size(area.center() - vec2(0.0, 40.0), vec2(64.0, 56.0)), t.accent.gamma_multiply(0.45), None, false);
            ui.painter().text(area.center() + vec2(0.0, 12.0), Align2::CENTER_CENTER, big, FontId::proportional(17.0), t.fg);
            ui.painter().text(area.center() + vec2(0.0, 36.0), Align2::CENTER_CENTER, small, FontId::proportional(13.0), t.dim);
            let bg = ui.interact(area, egui::Id::new("empty-bg"), Sense::click());
            bg.context_menu(|ui| self.bg_menu(ui));
            return;
        }
        // the background goes in first: egui gives clicks to the widget added
        // last, so the files (added after) sit on top of it
        let bg = ui.interact(area, egui::Id::new("files-bg"), Sense::click());
        let ctrl_shift = ui.input(|i| (i.modifiers.ctrl || i.modifiers.command, i.modifiers.shift));
        let mut clicked: Option<(usize, bool)> = None; // row, double
        let mut menu_row: Option<usize> = None;
        let mut drag_start: Option<usize> = None;
        let mut hovered_dir: Option<PathBuf> = None;
        let fade = (self.opened.elapsed().as_secs_f32() / 0.2).min(1.0);
        if fade < 1.0 {
            ui.ctx().request_repaint();
        }
        let places_ptr: Vec<(PathBuf, Glyph)> = self.places.iter().filter_map(|p| p.loc.dir().map(|d| (d.to_path_buf(), p.glyph))).collect();
        let special = |p: &Path| places_ptr.iter().find(|(d, g)| d == p && !matches!(g, Glyph::Root | Glyph::Star | Glyph::Drive)).map(|x| x.1);
        let scroll_to = self.scroll_to.take();
        match self.view {
            View::Grid => {
                let cell = vec2(112.0, 118.0);
                let cols = ((ui.available_width() - 8.0) / cell.x).floor().max(1.0) as usize;
                self.cols = cols;
                let rows = self.shown.len().div_ceil(cols);
                let mut sa = egui::ScrollArea::vertical().auto_shrink([false, false]);
                if let Some(r) = scroll_to {
                    let y = (r / cols) as f32 * cell.y;
                    sa = sa.vertical_scroll_offset((y - 100.0).max(0.0)).animated(true);
                    let _ = y;
                }
                sa.show_rows(ui, cell.y, rows, |ui, range| {
                    let left = ui.max_rect().min.x + ((ui.available_width() - cols as f32 * cell.x) / 2.0).max(4.0);
                    for row in range {
                        let (line, _) = ui.allocate_exact_size(vec2(ui.available_width(), cell.y), Sense::hover());
                        for c in 0..cols {
                            let i = row * cols + c;
                            let Some(&ei) = self.shown.get(i) else { break };
                            let e = self.entries[ei].clone();
                            let r = Rect::from_min_size(pos2(left + c as f32 * cell.x, line.min.y), cell).shrink(4.0);
                            let resp = ui.interact(r, egui::Id::new(("item", &e.path)), Sense::click_and_drag());
                            let sel = self.sel.contains(&e.path);
                            let cut = self.clip.as_ref().is_some_and(|(f, cut)| *cut && f.contains(&e.path));
                            let hov = ui.ctx().animate_bool_with_time(resp.id, resp.hovered(), 0.1);
                            let p = ui.painter();
                            if sel {
                                p.rect_filled(r, 12.0, t.accent.gamma_multiply(0.22));
                                p.rect_stroke(r, 12.0, Stroke::new(1.0, t.accent.gamma_multiply(0.6)), StrokeKind::Inside);
                            } else if hov > 0.0 {
                                p.rect_filled(r, 12.0, Color32::from_white_alpha((hov * 12.0) as u8));
                            }
                            let icon = Rect::from_center_size(pos2(r.center().x, r.min.y + 40.0), vec2(60.0, 60.0));
                            let lift = -2.0 * hov;
                            let icon = icon.translate(vec2(0.0, lift));
                            let dim = if cut { 0.45 } else { fade };
                            if e.is_dir {
                                let drop_here = self.drag.is_some() && resp.hovered() && !self.drag.as_ref().unwrap().contains(&e.path);
                                if drop_here {
                                    hovered_dir = Some(e.path.clone());
                                }
                                draw_folder(p, icon.shrink(4.0), t.accent.gamma_multiply(dim.max(0.3)), special(&e.path), drop_here || hov > 0.5);
                            } else if e.kind == Kind::Image {
                                match self.want_thumb(&e) {
                                    Some(tex) => {
                                        let s = tex.size_vec2();
                                        let k = (60.0 / s.x).min(60.0 / s.y);
                                        let ir = Rect::from_center_size(icon.center(), s * k);
                                        let p = ui.painter();
                                        p.rect_filled(ir.expand(1.0), 4.0, Color32::from_black_alpha(80));
                                        p.add(egui::Shape::Rect(egui::epaint::RectShape::filled(ir, 3.0, Color32::WHITE.gamma_multiply(dim)).with_texture(tex.id(), Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)))));
                                    }
                                    None => draw_file(ui.painter(), icon.shrink(4.0), &e),
                                }
                            } else {
                                draw_file(p, icon.shrink(4.0), &e);
                            }
                            if e.is_link {
                                let b = Rect::from_min_size(icon.left_bottom() - vec2(-6.0, 16.0), vec2(14.0, 14.0));
                                ui.painter().circle_filled(b.center(), 7.0, Color32::from_rgb(40, 40, 48));
                                ui.painter().text(b.center(), Align2::CENTER_CENTER, "↗", FontId::proportional(10.0), t.fg);
                            }
                            let mark = self.git_mark(&e);
                            if let Some(m) = mark.filter(|m| *m != git::Mark::Ignored) {
                                let c = Color32::from_rgb(m.rgb()[0], m.rgb()[1], m.rgb()[2]);
                                let b = pos2(icon.max.x - 6.0, icon.min.y + 10.0);
                                ui.painter().circle_filled(b, 8.0, Color32::from_rgb(20, 20, 25));
                                ui.painter().circle_filled(b, 6.5, c);
                                ui.painter().text(b, Align2::CENTER_CENTER, m.letter(), FontId::proportional(9.0), Color32::BLACK);
                            }
                            // name: two lines, ellipsized
                            let name_rect = Rect::from_min_max(pos2(r.min.x + 4.0, r.min.y + 76.0), pos2(r.max.x - 4.0, r.max.y - 2.0));
                            let name_c = match mark {
                                Some(git::Mark::Ignored) => t.dim.gamma_multiply(0.8),
                                _ if sel => t.fg,
                                _ => t.fg.gamma_multiply(0.9),
                            };
                            let mut job = egui::text::LayoutJob::simple(e.name.clone(), FontId::proportional(12.5), name_c, name_rect.width());
                            job.halign = Align::Center;
                            job.wrap.max_rows = 2;
                            job.wrap.break_anywhere = true;
                            let g = ui.painter().layout_job(job);
                            ui.painter().galley(pos2(name_rect.center().x, name_rect.min.y), g, t.fg);
                            if resp.double_clicked() {
                                clicked = Some((i, true));
                            } else if resp.clicked() {
                                clicked = Some((i, false));
                            }
                            if resp.secondary_clicked() {
                                menu_row = Some(i);
                            }
                            if resp.drag_started() {
                                drag_start = Some(i);
                            }
                            let tip = if let Some(o) = &e.origin { format!("{}\nfrom {}", e.name, short(o)) } else { format!("{}\n{}{}", e.name, if e.is_dir { "Folder".to_string() } else { format!("{} · {}", e.kind.label(), fsops::human(e.size)) }, format!(" · {}", fmt_time(e.modified))) };
                            resp.on_hover_text_at_pointer(tip).context_menu(|ui| self.item_menu(ui, &e));
                        }
                    }
                });
            }
            View::List => {
                // header
                let (hr, _) = ui.allocate_exact_size(vec2(ui.available_width(), 26.0), Sense::hover());
                let cols_x = [hr.min.x + 46.0, hr.max.x - 360.0, hr.max.x - 230.0, hr.max.x - 110.0];
                for (i, (name, by)) in [("Name", SortBy::Name), ("Modified", SortBy::Modified), ("Size", SortBy::Size), ("Type", SortBy::Kind)].iter().enumerate() {
                    let r = Rect::from_min_max(pos2(cols_x[i] - 6.0, hr.min.y), pos2(if i < 3 { cols_x[i + 1] - 10.0 } else { hr.max.x }, hr.max.y));
                    let resp = ui.interact(r, egui::Id::new(("hdr", i)), Sense::click());
                    let on = self.sort.0 == *by;
                    let label = if on { format!("{name} {}", if self.sort.1 { "↑" } else { "↓" }) } else { name.to_string() };
                    ui.painter().text(pos2(cols_x[i], hr.center().y), Align2::LEFT_CENTER, label, FontId::proportional(12.5), if on || resp.hovered() { t.fg } else { t.dim });
                    if resp.clicked() {
                        self.sort = (*by, if on { !self.sort.1 } else { true });
                        self.dirty = true;
                    }
                }
                ui.painter().line_segment([hr.left_bottom(), hr.right_bottom()], Stroke::new(1.0, Color32::from_white_alpha(14)));
                let row_h = 32.0;
                let mut sa = egui::ScrollArea::vertical().auto_shrink([false, false]);
                if let Some(r) = scroll_to {
                    sa = sa.vertical_scroll_offset((r as f32 * row_h - 120.0).max(0.0)).animated(true);
                }
                sa.show_rows(ui, row_h, self.shown.len(), |ui, range| {
                    for i in range {
                        let e = self.entries[self.shown[i]].clone();
                        let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), row_h), Sense::click_and_drag());
                        let sel = self.sel.contains(&e.path);
                        let p = ui.painter();
                        if sel {
                            p.rect_filled(r.shrink2(vec2(4.0, 1.0)), 8.0, t.accent.gamma_multiply(0.22));
                        } else if resp.hovered() {
                            p.rect_filled(r.shrink2(vec2(4.0, 1.0)), 8.0, Color32::from_white_alpha(10));
                        } else if i % 2 == 1 {
                            p.rect_filled(r.shrink2(vec2(4.0, 1.0)), 8.0, Color32::from_white_alpha(3));
                        }
                        let icon = Rect::from_center_size(pos2(r.min.x + 26.0, r.center().y), vec2(22.0, 22.0));
                        if e.is_dir {
                            let drop_here = self.drag.is_some() && resp.hovered() && !self.drag.as_ref().unwrap().contains(&e.path);
                            if drop_here {
                                hovered_dir = Some(e.path.clone());
                                p.rect_stroke(r.shrink2(vec2(4.0, 1.0)), 8.0, Stroke::new(1.5, t.accent), StrokeKind::Inside);
                            }
                            draw_folder(p, icon, t.accent, None, drop_here);
                        } else {
                            draw_file(p, icon, &e);
                        }
                        let x = [r.min.x + 46.0, r.max.x - 360.0, r.max.x - 230.0, r.max.x - 110.0];
                        let name_w = x[1] - x[0] - 16.0;
                        let g = ui.painter().layout_no_wrap(e.name.clone(), FontId::proportional(13.5), t.fg);
                        let name = if g.size().x > name_w {
                            let keep = ((name_w / g.size().x) * e.name.chars().count() as f32) as usize;
                            e.name.chars().take(keep.saturating_sub(2)).collect::<String>() + "…"
                        } else {
                            e.name.clone()
                        };
                        let mark = self.git_mark(&e);
                        let p = ui.painter();
                        let name_c = match mark {
                            Some(git::Mark::Ignored) => t.dim.gamma_multiply(0.8),
                            Some(m) => Color32::from_rgb(m.rgb()[0], m.rgb()[1], m.rgb()[2]).lerp_to_gamma(t.fg, 0.35),
                            None => t.fg,
                        };
                        p.text(pos2(x[0], r.center().y), Align2::LEFT_CENTER, name, FontId::proportional(13.5), name_c);
                        if let Some(m) = mark.filter(|m| *m != git::Mark::Ignored) {
                            p.text(pos2(x[1] - 22.0, r.center().y), Align2::CENTER_CENTER, m.letter(), FontId::proportional(12.0), Color32::from_rgb(m.rgb()[0], m.rgb()[1], m.rgb()[2]));
                        }
                        let sub = match &e.origin {
                            Some(o) => short(o.parent().unwrap_or(o)),
                            None => fmt_time(e.modified),
                        };
                        p.text(pos2(x[1], r.center().y), Align2::LEFT_CENTER, sub, FontId::proportional(12.5), t.dim);
                        p.text(pos2(x[2], r.center().y), Align2::LEFT_CENTER, if e.is_dir { "—".into() } else { fsops::human(e.size) }, FontId::proportional(12.5), t.dim);
                        p.text(pos2(x[3], r.center().y), Align2::LEFT_CENTER, e.kind.label(), FontId::proportional(12.5), t.dim);
                        if resp.double_clicked() {
                            clicked = Some((i, true));
                        } else if resp.clicked() {
                            clicked = Some((i, false));
                        }
                        if resp.secondary_clicked() {
                            menu_row = Some(i);
                        }
                        if resp.drag_started() {
                            drag_start = Some(i);
                        }
                        resp.context_menu(|ui| self.item_menu(ui, &e));
                    }
                });
            }
        }
        // background: click to clear, right-click for folder actions
        if bg.clicked() && clicked.is_none() {
            self.sel.clear();
            self.cursor = None;
        }
        bg.context_menu(|ui| self.bg_menu(ui));
        if let Some((i, double)) = clicked {
            if double {
                if let Some(e) = self.entry_at(i).cloned() {
                    self.open(&e);
                }
            } else {
                self.select_row(i, ctrl_shift.0, ctrl_shift.1);
            }
        }
        if let Some(i) = menu_row {
            if let Some(e) = self.entry_at(i) {
                if !self.sel.contains(&e.path) {
                    self.select_row(i, false, false);
                }
            }
        }
        if let Some(i) = drag_start {
            if let Some(e) = self.entry_at(i) {
                if !self.sel.contains(&e.path) {
                    self.select_row(i, false, false);
                }
                if self.loc != Loc::Trash {
                    self.drag = Some(self.selected());
                }
            }
        }
        if hovered_dir.is_some() {
            self.drop_on = hovered_dir;
        }
    }

    fn bg_menu(&mut self, ui: &mut egui::Ui) {
        ui.set_min_width(200.0);
        if self.loc == Loc::Trash {
            if ui.button("Empty the trash").clicked() {
                self.dialog = Some(Dialog::ConfirmDelete(vec![]));
                ui.close();
            }
            return;
        }
        let in_dir = self.loc.dir().is_some();
        if ui.add_enabled(in_dir, egui::Button::new("New folder").shortcut_text("Ctrl+Shift+N")).clicked() {
            self.dialog = Some(Dialog::NewFolder("New folder".into()));
            ui.close();
        }
        if ui.add_enabled(in_dir, egui::Button::new("New empty file")).clicked() {
            self.dialog = Some(Dialog::NewFile("Untitled.txt".into()));
            ui.close();
        }
        if ui.add_enabled(in_dir && self.clip.is_some(), egui::Button::new("Paste").shortcut_text("Ctrl+V")).clicked() {
            self.paste();
            ui.close();
        }
        ui.separator();
        if ui.add(egui::Button::new("Select all").shortcut_text("Ctrl+A")).clicked() {
            self.sel = self.shown.iter().map(|&i| self.entries[i].path.clone()).collect();
            ui.close();
        }
        if ui.add_enabled(in_dir, egui::Button::new("Open terminal here")).clicked() {
            self.terminal_here();
            ui.close();
        }
        if ui.add(egui::Button::selectable(self.hidden, "Show hidden files").shortcut_text("Ctrl+H")).clicked() {
            self.hidden = !self.hidden;
            self.dirty = true;
            ui.close();
        }
        if ui.add(egui::Button::selectable(self.preview, "Preview panel").shortcut_text("F3")).clicked() {
            self.preview = !self.preview;
            ui.close();
        }
        if ui.add(egui::Button::new("New tab").shortcut_text("Ctrl+T")).clicked() {
            self.new_tab();
            ui.close();
        }
        ui.separator();
        match self.git.clone() {
            Some(g) => {
                ui.menu_button(format!("Git · {}", g.branch), |ui| {
                    ui.set_min_width(210.0);
                    let busy = self.git_busy.is_some();
                    if ui.add_enabled(!busy && g.changed > 0, egui::Button::new(format!("Commit… ({} changed)", g.changed))).clicked() {
                        self.dialog = Some(Dialog::Commit(String::new(), g.staged == 0));
                        ui.close();
                    }
                    if ui.add_enabled(!busy, egui::Button::new(if g.behind > 0 { format!("Pull ({} new)", g.behind) } else { "Pull".into() })).clicked() {
                        self.git_action("pull", g.root.clone(), |r| git::run(r, &["pull", "--ff-only"]));
                        ui.close();
                    }
                    if ui.add_enabled(!busy, egui::Button::new(if g.ahead > 0 { format!("Push ({} to send)", g.ahead) } else { "Push".into() })).clicked() {
                        self.git_action("push", g.root.clone(), |r| git::run(r, &["push"]));
                        ui.close();
                    }
                    if ui.add_enabled(!busy, egui::Button::new("Stage everything")).clicked() {
                        self.git_action("stage", g.root.clone(), |r| git::run(r, &["add", "-A"]));
                        ui.close();
                    }
                    ui.separator();
                    if ui.button("History").clicked() {
                        self.in_terminal(&g.root, "git -c color.ui=always log --graph --oneline --decorate -n 300 | less -R");
                        ui.close();
                    }
                    if ui.button("Status in a terminal").clicked() {
                        self.in_terminal(&g.root, "git status; echo; git -c color.ui=always diff --stat");
                        ui.close();
                    }
                });
            }
            None if in_dir => {
                if ui.button("Clone a git repository here…").clicked() {
                    self.dialog = Some(Dialog::Clone(String::new()));
                    ui.close();
                }
            }
            None => {}
        }
    }

    /// what the picker's main button would return now
    fn pick_result(&self) -> Option<Vec<PathBuf>> {
        let p = self.pick.as_ref()?;
        let dir = self.loc.dir()?.to_path_buf();
        if let Some(name) = &p.save {
            let n = name.trim();
            return (!n.is_empty() && !n.contains('/')).then(|| vec![dir.join(n)]);
        }
        let sel: Vec<&Entry> = self.shown.iter().map(|&i| &self.entries[i]).filter(|e| self.sel.contains(&e.path)).collect();
        if p.folder {
            return Some(vec![match sel.as_slice() {
                [one] if one.is_dir => one.path.clone(),
                _ => dir,
            }]);
        }
        let files: Vec<PathBuf> = sel.iter().filter(|e| !e.is_dir).map(|e| e.path.clone()).collect();
        if files.is_empty() || (!p.multiple && files.len() > 1) {
            None
        } else {
            Some(files)
        }
    }

    fn pick_confirm(&mut self) {
        if let Some(r) = self.pick_result() {
            self.choose(r);
        }
    }

    fn pick_bar(&mut self, ui: &mut egui::Ui) {
        let t = theme();
        let Some(p) = self.pick.clone() else { return };
        let result = self.pick_result();
        ui.horizontal_centered(|ui| {
            ui.label(RichText::new(&p.title).size(14.0).strong().color(t.fg));
            if !p.accept.is_empty() {
                ui.label(RichText::new(format!("  {}", p.accept.join(", "))).size(12.0).color(t.dim));
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let exists = p.save.is_some() && result.as_ref().is_some_and(|r| r[0].exists());
                let verb = match (&p.save, p.folder) {
                    (Some(_), _) if exists => "Replace",
                    (Some(_), _) => "Save",
                    (None, true) => "Choose this folder",
                    _ => "Open",
                };
                let fill = if exists { Color32::from_rgb(220, 60, 75) } else { t.accent };
                if ui.add_enabled(result.is_some(), egui::Button::new(RichText::new(verb).color(Color32::WHITE)).fill(fill).min_size(vec2(100.0, 32.0)).corner_radius(16)).clicked() {
                    self.pick_confirm();
                }
                if ui.add(egui::Button::new("Cancel").min_size(vec2(84.0, 32.0)).corner_radius(16)).clicked() {
                    std::process::exit(1);
                }
                if let Some(name) = p.save {
                    let mut n = name;
                    let r = ui.add(egui::TextEdit::singleline(&mut n).desired_width(260.0).hint_text("file name"));
                    if ui.ctx().data(|d| d.get_temp::<bool>(egui::Id::new("pick-name-init")).is_none()) {
                        r.request_focus();
                        ui.ctx().data_mut(|d| d.insert_temp(egui::Id::new("pick-name-init"), true));
                    }
                    if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                        self.pick_confirm();
                    }
                    if let Some(pk) = self.pick.as_mut() {
                        pk.save = Some(n);
                    }
                    ui.label(RichText::new("name").color(t.dim));
                }
            });
        });
    }

    fn statusbar(&mut self, ui: &mut egui::Ui) {
        let t = theme();
        ui.horizontal_centered(|ui| {
            let n = self.shown.len();
            let mut s = format!("{n} {}", if n == 1 { "item" } else { "items" });
            if !self.sel.is_empty() {
                let size: u64 = self.shown.iter().map(|&i| &self.entries[i]).filter(|e| self.sel.contains(&e.path) && !e.is_dir).map(|e| e.size).sum();
                s += &format!("  ·  {} selected", self.sel.len());
                if size > 0 {
                    s += &format!(" ({})", fsops::human(size));
                }
            }
            if self.loading {
                s += "  ·  loading…";
            }
            ui.label(RichText::new(s).size(12.5).color(t.dim));
            if let Some(g) = &self.git {
                let mut b = format!("  git {}", g.branch);
                if g.ahead > 0 {
                    b += &format!("  ↑{}", g.ahead);
                }
                if g.behind > 0 {
                    b += &format!("  ↓{}", g.behind);
                }
                if g.changed > 0 {
                    b += &format!("  ·  {} changed", g.changed);
                }
                ui.label(RichText::new(b).size(12.5).color(t.accent)).on_hover_text("git: right-click the background for commit, pull, push");
            }
            if let Some(v) = self.git_busy {
                ui.spinner();
                ui.label(RichText::new(format!("git {v}…")).size(12.5).color(t.dim));
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                for op in &self.ops {
                    let total = op.prog.total.load(Ordering::Relaxed);
                    let done = op.prog.done.load(Ordering::Relaxed);
                    let f = if total > 0 { done as f32 / total as f32 } else { (op.started.elapsed().as_secs_f32() * 0.8).fract() };
                    let (r, _) = ui.allocate_exact_size(vec2(120.0, 6.0), Sense::hover());
                    ui.painter().rect_filled(r, 3.0, Color32::from_white_alpha(16));
                    ui.painter().rect_filled(Rect::from_min_size(r.min, vec2(r.width() * f.clamp(0.02, 1.0), 6.0)), 3.0, t.accent);
                    ui.label(RichText::new(op.verb).size(12.5).color(t.fg));
                    ui.ctx().request_repaint_after(Duration::from_millis(100));
                }
            });
        });
    }

    fn dialogs(&mut self, ctx: &egui::Context) {
        let Some(d) = self.dialog.take() else { return };
        let t = theme();
        let mut keep = true;
        let mut next: Option<Dialog> = None;
        let modal = egui::Modal::new(egui::Id::new("dialog")).frame(egui::Frame::NONE.fill(Color32::from_rgb(22, 22, 27)).corner_radius(16).inner_margin(Margin::same(20)).stroke(Stroke::new(1.0, Color32::from_white_alpha(16))));
        let enter = ctx.input(|i| i.key_pressed(Key::Enter));
        let esc = ctx.input(|i| i.key_pressed(Key::Escape));
        let resp = modal.show(ctx, |ui| {
            ui.set_width(380.0);
            match d {
                Dialog::Rename(..) | Dialog::NewFolder(_) | Dialog::NewFile(_) => {
                    let (title, verb) = match &d {
                        Dialog::Rename(..) => ("Rename", "Rename"),
                        Dialog::NewFolder(_) => ("New folder", "Create"),
                        _ => ("New file", "Create"),
                    };
                    let mut text = match &d {
                        Dialog::Rename(_, s) | Dialog::NewFolder(s) | Dialog::NewFile(s) => s.clone(),
                        _ => String::new(),
                    };
                    ui.label(RichText::new(title).size(18.0).strong().color(t.fg));
                    ui.add_space(10.0);
                    let id = egui::Id::new("dialog-text");
                    let out = egui::TextEdit::singleline(&mut text).id(id).desired_width(f32::INFINITY).font(FontId::proportional(15.0)).show(ui);
                    if !ui.ctx().memory(|m| m.has_focus(id)) && ui.ctx().data(|dd| dd.get_temp::<bool>(id.with("init")).is_none()) {
                        out.response.request_focus();
                        // select the name without the extension
                        let stem = text.rfind('.').filter(|&i| i > 0 && !matches!(d, Dialog::NewFolder(_))).unwrap_or(text.chars().count());
                        let mut st = out.state.clone();
                        st.cursor.set_char_range(Some(egui::text::CCursorRange::two(egui::text::CCursor::new(0), egui::text::CCursor::new(stem))));
                        st.store(ui.ctx(), id);
                        ui.ctx().data_mut(|dd| dd.insert_temp(id.with("init"), true));
                    }
                    let bad = text.is_empty() || text.contains('/') || text == "." || text == "..";
                    ui.add_space(14.0);
                    let mut go = false;
                    ui.horizontal(|ui| {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            go = ui.add_enabled(!bad, egui::Button::new(RichText::new(verb).color(Color32::WHITE)).fill(t.accent).min_size(vec2(90.0, 32.0)).corner_radius(16)).clicked();
                            if ui.add(egui::Button::new("Cancel").min_size(vec2(80.0, 32.0)).corner_radius(16)).clicked() {
                                keep = false;
                            }
                        });
                    });
                    if (go || enter) && !bad {
                        keep = false;
                        let dir = self.loc.dir().map(Path::to_path_buf).unwrap_or_else(home);
                        let r = match &d {
                            Dialog::Rename(p, _) => {
                                let to = p.with_file_name(&text);
                                if to.exists() && to != *p {
                                    Err(format!("“{text}” already exists"))
                                } else {
                                    std::fs::rename(p, &to).map(|_| to).map_err(|e| e.to_string())
                                }
                            }
                            Dialog::NewFolder(_) => {
                                let to = fsops::free_name(&dir, &text);
                                std::fs::create_dir(&to).map(|_| to).map_err(|e| e.to_string())
                            }
                            _ => {
                                let to = fsops::free_name(&dir, &text);
                                std::fs::OpenOptions::new().write(true).create_new(true).open(&to).map(|_| to).map_err(|e| e.to_string())
                            }
                        };
                        match r {
                            Ok(p) => {
                                self.sel.clear();
                                self.sel.insert(p);
                                self.reload_keep();
                            }
                            Err(e) => self.toast(e, true),
                        }
                    } else if keep {
                        next = Some(match d {
                            Dialog::Rename(p, _) => Dialog::Rename(p, text),
                            Dialog::NewFolder(_) => Dialog::NewFolder(text),
                            _ => Dialog::NewFile(text),
                        });
                    }
                }
                Dialog::Commit(ref msg, all) => {
                    let mut msg = msg.clone();
                    let mut all = all;
                    let g = self.git.clone().unwrap_or_default();
                    ui.label(RichText::new(format!("Commit to {}", g.branch)).size(18.0).strong().color(t.fg));
                    ui.add_space(4.0);
                    ui.label(RichText::new(format!("{} changed · {} staged", g.changed, g.staged)).color(t.dim));
                    ui.add_space(10.0);
                    let id = egui::Id::new("dialog-text");
                    let r = ui.add(egui::TextEdit::multiline(&mut msg).id(id).hint_text("what did you change?").desired_rows(3).desired_width(f32::INFINITY));
                    if ui.ctx().data(|dd| dd.get_temp::<bool>(id.with("init")).is_none()) {
                        r.request_focus();
                        ui.ctx().data_mut(|dd| dd.insert_temp(id.with("init"), true));
                    }
                    ui.checkbox(&mut all, "stage every change first");
                    ui.add_space(12.0);
                    let mut go = false;
                    let ctrl_enter = ui.input(|i| i.modifiers.ctrl && i.key_pressed(Key::Enter));
                    ui.horizontal(|ui| {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            go = ui.add_enabled(!msg.trim().is_empty(), egui::Button::new(RichText::new("Commit").color(Color32::WHITE)).fill(t.accent).min_size(vec2(90.0, 32.0)).corner_radius(16)).clicked();
                            if ui.add(egui::Button::new("Cancel").min_size(vec2(80.0, 32.0)).corner_radius(16)).clicked() {
                                keep = false;
                            }
                            ui.label(RichText::new("Ctrl+Enter").small().color(t.dim));
                        });
                    });
                    if (go || ctrl_enter) && !msg.trim().is_empty() {
                        keep = false;
                        let m = msg.trim().to_string();
                        self.git_action("commit", g.root.clone(), move |r| {
                            if all {
                                git::run(r, &["add", "-A"])?;
                            }
                            git::run(r, &["commit", "-m", &m])
                        });
                    } else if keep {
                        next = Some(Dialog::Commit(msg, all));
                    }
                }
                Dialog::Clone(ref url) => {
                    let mut url = url.clone();
                    ui.label(RichText::new("Clone a repository").size(18.0).strong().color(t.fg));
                    ui.add_space(4.0);
                    ui.label(RichText::new("it lands in this folder").color(t.dim));
                    ui.add_space(10.0);
                    let id = egui::Id::new("dialog-text");
                    let r = ui.add(egui::TextEdit::singleline(&mut url).id(id).hint_text("https://github.com/someone/thing").desired_width(f32::INFINITY));
                    if ui.ctx().data(|dd| dd.get_temp::<bool>(id.with("init")).is_none()) {
                        r.request_focus();
                        ui.ctx().data_mut(|dd| dd.insert_temp(id.with("init"), true));
                    }
                    let ok = !url.trim().is_empty() && !url.trim().starts_with('-');
                    ui.add_space(12.0);
                    let mut go = false;
                    ui.horizontal(|ui| {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            go = ui.add_enabled(ok, egui::Button::new(RichText::new("Clone").color(Color32::WHITE)).fill(t.accent).min_size(vec2(90.0, 32.0)).corner_radius(16)).clicked();
                            if ui.add(egui::Button::new("Cancel").min_size(vec2(80.0, 32.0)).corner_radius(16)).clicked() {
                                keep = false;
                            }
                        });
                    });
                    if (go || enter) && ok {
                        keep = false;
                        let u = url.trim().to_string();
                        if let Some(d) = self.loc.dir().map(Path::to_path_buf) {
                            self.git_action("clone", d, move |r| git::run(r, &["clone", "--", &u]));
                        }
                    } else if keep {
                        next = Some(Dialog::Clone(url));
                    }
                }
                Dialog::ConfirmDiscard(ref files) => {
                    ui.label(RichText::new("Throw away changes?").size(18.0).strong().color(t.fg));
                    ui.add_space(6.0);
                    let what = if files.len() == 1 { format!("“{}”", files[0].file_name().unwrap_or_default().to_string_lossy()) } else { format!("{} items", files.len()) };
                    ui.label(RichText::new(format!("{what} goes back to the last commit. Your edits are lost.")).color(t.dim));
                    ui.add_space(14.0);
                    let mut go = false;
                    ui.horizontal(|ui| {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            go = ui.add(egui::Button::new(RichText::new("Discard").color(Color32::WHITE)).fill(Color32::from_rgb(220, 60, 75)).min_size(vec2(90.0, 32.0)).corner_radius(16)).clicked();
                            if ui.add(egui::Button::new("Cancel").min_size(vec2(80.0, 32.0)).corner_radius(16)).clicked() {
                                keep = false;
                            }
                        });
                    });
                    if go {
                        keep = false;
                        if let Some((root, f)) = self.git_rel() {
                            self.git_action("discard", root, move |r| git::discard(r, &f));
                        }
                    } else if keep {
                        next = Some(Dialog::ConfirmDiscard(files.clone()));
                    }
                }
                Dialog::ConfirmDelete(ref files) => {
                    let empty_trash = files.is_empty();
                    ui.label(RichText::new(if empty_trash { "Empty the trash?" } else { "Delete for good?" }).size(18.0).strong().color(t.fg));
                    ui.add_space(6.0);
                    let what = if empty_trash {
                        "Everything in the trash will be gone. This can't be undone.".to_string()
                    } else if files.len() == 1 {
                        format!("“{}” will be gone. This can't be undone.", files[0].file_name().unwrap_or_default().to_string_lossy())
                    } else {
                        format!("{} items will be gone. This can't be undone.", files.len())
                    };
                    ui.label(RichText::new(what).color(t.dim));
                    ui.add_space(14.0);
                    let mut go = false;
                    ui.horizontal(|ui| {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            go = ui.add(egui::Button::new(RichText::new("Delete").color(Color32::WHITE)).fill(Color32::from_rgb(220, 60, 75)).min_size(vec2(90.0, 32.0)).corner_radius(16)).clicked();
                            if ui.add(egui::Button::new("Cancel").min_size(vec2(80.0, 32.0)).corner_radius(16)).clicked() {
                                keep = false;
                            }
                        });
                    });
                    if go {
                        keep = false;
                        self.run(if empty_trash { Op::EmptyTrash } else { Op::Delete(files.clone()) });
                    } else if keep {
                        next = Some(Dialog::ConfirmDelete(files.clone()));
                    }
                }
                Dialog::Props(ref e, ref slot) => {
                    ui.horizontal(|ui| {
                        let (r, _) = ui.allocate_exact_size(vec2(48.0, 48.0), Sense::hover());
                        if e.is_dir {
                            draw_folder(ui.painter(), r, t.accent, None, false);
                        } else {
                            draw_file(ui.painter(), r, e);
                        }
                        ui.vertical(|ui| {
                            ui.label(RichText::new(&e.name).size(16.0).strong().color(t.fg));
                            ui.label(RichText::new(e.kind.label()).color(t.dim));
                        });
                    });
                    ui.add_space(10.0);
                    let size = match *slot.lock().unwrap() {
                        Some((s, n)) if e.is_dir => format!("{} in {n} files", fsops::human(s)),
                        Some((s, _)) => format!("{} ({s} bytes)", fsops::human(s)),
                        None => "counting…".into(),
                    };
                    egui::Grid::new("props").num_columns(2).spacing(vec2(16.0, 8.0)).show(ui, |ui| {
                        let row = |ui: &mut egui::Ui, k: &str, v: String| {
                            ui.label(RichText::new(k).color(t.dim));
                            ui.label(RichText::new(v).color(t.fg));
                            ui.end_row();
                        };
                        row(ui, "Size", size);
                        row(ui, "Where", short(e.path.parent().unwrap_or(&e.path)));
                        row(ui, "Modified", fmt_time(e.modified));
                        row(ui, "Permissions", fsops::perms(e.mode, e.is_dir));
                        if e.is_link {
                            row(ui, "Links to", std::fs::read_link(&e.path).map(|p| p.display().to_string()).unwrap_or_default());
                        }
                        if let Some(o) = &e.origin {
                            row(ui, "From", short(o));
                        }
                    });
                    ui.add_space(12.0);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.add(egui::Button::new("Close").min_size(vec2(80.0, 32.0)).corner_radius(16)).clicked() || enter {
                            keep = false;
                        }
                    });
                    if keep {
                        next = Some(Dialog::Props(e.clone(), slot.clone()));
                    }
                }
                Dialog::OpenWith(ref files) => {
                    ui.label(RichText::new("Open with").size(18.0).strong().color(t.fg));
                    ui.add_space(8.0);
                    let mime = files.first().map(|f| fsops::mime_of(f, false)).unwrap_or_default();
                    let apps = self.apps.get_or_insert_with(cry_shell::desktop::entries).clone();
                    let major = mime.split('/').next().unwrap_or("").to_string();
                    let mut fit: Vec<&cry_shell::desktop::Entry> = apps.iter().filter(|a| a.mime.iter().any(|m| *m == mime)).collect();
                    let mut more: Vec<&cry_shell::desktop::Entry> = apps.iter().filter(|a| !fit.iter().any(|f| f.id == a.id) && a.mime.iter().any(|m| m.split('/').next() == Some(major.as_str()))).collect();
                    fit.truncate(12);
                    more.truncate(12);
                    egui::ScrollArea::vertical().max_height(360.0).show(ui, |ui| {
                        for (title, list) in [("Suggested", &fit), ("Other apps", &more)] {
                            if list.is_empty() {
                                continue;
                            }
                            ui.label(RichText::new(title).size(12.0).color(t.dim));
                            for a in list.iter() {
                                if ui.add(egui::Button::new(RichText::new(&a.name).size(14.0)).min_size(vec2(ui.available_width(), 30.0)).frame(false)).clicked() {
                                    a.launch_with(files);
                                    keep = false;
                                }
                            }
                            ui.add_space(6.0);
                        }
                        if fit.is_empty() && more.is_empty() {
                            ui.label(RichText::new(format!("No installed app says it opens {mime}.")).color(t.dim));
                        }
                    });
                    ui.add_space(8.0);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.add(egui::Button::new("Cancel").min_size(vec2(80.0, 32.0)).corner_radius(16)).clicked() {
                            keep = false;
                        }
                    });
                    if keep {
                        next = Some(Dialog::OpenWith(files.clone()));
                    }
                }
            }
        });
        if resp.should_close() || esc {
            keep = false;
        }
        if keep {
            self.dialog = next;
        } else {
            ctx.data_mut(|dd| dd.remove::<bool>(egui::Id::new("dialog-text").with("init")));
        }
    }
}

fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

fn terminal_cmd() -> String {
    cry_common::config::Config::load().map(|c| c.general.terminal).unwrap_or_else(|_| "foot".into())
}

/// "file2" sorts before "file10".
fn natural(s: &str) -> Vec<(u8, u64, String)> {
    let mut out = vec![];
    let mut num = String::new();
    let mut txt = String::new();
    for c in s.to_lowercase().chars() {
        if c.is_ascii_digit() {
            if !txt.is_empty() {
                out.push((1, 0, std::mem::take(&mut txt)));
            }
            num.push(c);
        } else {
            if !num.is_empty() {
                out.push((0, num.parse().unwrap_or(u64::MAX), std::mem::take(&mut num)));
            }
            txt.push(c);
        }
    }
    if !num.is_empty() {
        out.push((0, num.parse().unwrap_or(u64::MAX), num));
    }
    if !txt.is_empty() {
        out.push((1, 0, txt));
    }
    out
}

impl eframe::App for Files {
    /// test hook: PUDDLE_TEST_CLICK="x,y" double-clicks there 2 s after start
    fn raw_input_hook(&mut self, _ctx: &egui::Context, raw: &mut egui::RawInput) {
        let Ok(spec) = std::env::var("PUDDLE_TEST_CLICK") else { return };
        if self.started.elapsed().as_secs_f32() < 2.0 || self.test_step >= 6 {
            return;
        }
        self.test_step += 1;
        let step = self.test_step;
        let mut it = spec.split(',').filter_map(|v| v.parse::<f32>().ok());
        let pos = pos2(it.next().unwrap_or(0.0), it.next().unwrap_or(0.0));
        raw.events.push(egui::Event::PointerMoved(pos));
        if step >= 1 && step <= 4 {
            raw.events.push(egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed: step % 2 == 1, modifiers: Default::default() });
        }
        let line = format!("step {step} at {pos:?}, loc {:?}, focused {} events {:?}\n", self.loc, raw.focused, raw.events.len());
        let path = std::env::var("PUDDLE_TEST_LOG").unwrap_or("/dev/null".into());
        let old = std::fs::read_to_string(&path).unwrap_or_default();
        let _ = std::fs::write(&path, old + &line);
        self.ctx.request_repaint();
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.poll();
        self.drop_on = None;
        let t = theme();
        egui::Panel::top("toolbar").frame(egui::Frame::NONE.fill(Color32::from_rgb(17, 17, 21)).inner_margin(Margin { left: 10, right: 12, top: 10, bottom: 10 })).show(ui, |ui| self.toolbar(ui));
        if self.pick.is_some() {
            egui::Panel::bottom("pick").exact_size(56.0).frame(egui::Frame::NONE.fill(Color32::from_rgb(20, 20, 25)).inner_margin(Margin::symmetric(16, 0))).show(ui, |ui| self.pick_bar(ui));
        }
        egui::Panel::bottom("status").exact_size(30.0).frame(egui::Frame::NONE.fill(Color32::from_rgb(17, 17, 21)).inner_margin(Margin::symmetric(16, 0))).show(ui, |ui| self.statusbar(ui));
        // small windows (a tiled half screen) drop the sidebar
        let wide = ctx.content_rect().width() >= 760.0;
        if wide {
        egui::Panel::left("places").exact_size(210.0).resizable(false).frame(egui::Frame::NONE.fill(Color32::from_rgb(17, 17, 21)).inner_margin(Margin { left: 8, right: 8, top: 6, bottom: 8 })).show(ui, |ui| self.sidebar(ui));
        }
        if !self.tabs.is_empty() {
            egui::Panel::top("tabs").frame(egui::Frame::NONE.fill(Color32::from_rgb(14, 14, 18)).inner_margin(Margin { left: 10, right: 10, top: 4, bottom: 4 })).show(ui, |ui| self.tab_strip(ui));
        }
        if self.preview && ctx.content_rect().width() >= 640.0 {
            egui::Panel::right("preview").exact_size(280.0).resizable(false).frame(egui::Frame::NONE.fill(Color32::from_rgb(15, 15, 19)).inner_margin(Margin::same(14))).show(ui, |ui| self.preview_panel(ui));
        }
        egui::CentralPanel::default().frame(egui::Frame::NONE.fill(Color32::from_rgb(12, 12, 15)).inner_margin(Margin { left: 10, right: 6, top: 8, bottom: 4 })).show(ui, |ui| self.files(ui));

        // dragging files around
        if let Some(files) = &self.drag {
            let ptr = ctx.pointer_latest_pos();
            if let Some(p) = ptr {
                let copy = ctx.input(|i| i.modifiers.ctrl);
                let label = format!("{} {}", if copy { "Copy" } else { "Move" }, if files.len() == 1 { files[0].file_name().unwrap_or_default().to_string_lossy().to_string() } else { format!("{} items", files.len()) });
                let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::new("drag")));
                let g = painter.layout_no_wrap(label, FontId::proportional(13.0), t.fg);
                let r = Rect::from_min_size(p + vec2(14.0, 10.0), g.size() + vec2(20.0, 12.0));
                painter.rect_filled(r, 10.0, Color32::from_rgb(30, 30, 38));
                painter.rect_stroke(r, 10.0, Stroke::new(1.0, if self.drop_on.is_some() { t.accent } else { Color32::from_white_alpha(30) }), StrokeKind::Inside);
                painter.galley(r.min + vec2(10.0, 6.0), g, t.fg);
                ctx.set_cursor_icon(if self.drop_on.is_some() { CursorIcon::Grabbing } else { CursorIcon::NoDrop });
            }
            if ctx.input(|i| i.pointer.any_released()) {
                let files = self.drag.take().unwrap();
                if let Some(dst) = self.drop_on.take() {
                    let copy = ctx.input(|i| i.modifiers.ctrl);
                    if !files.iter().any(|f| *f == dst || f.parent() == Some(dst.as_path()) && !copy) {
                        self.run(if copy { Op::Copy(files, dst) } else { Op::Move(files, dst) });
                    }
                }
            }
        }

        if std::env::var_os("PUDDLE_TEST_CLICK").is_some() {
            let (c, d, pos) = ctx.input(|i| (i.pointer.any_click(), i.pointer.button_double_clicked(egui::PointerButton::Primary), i.pointer.latest_pos()));
            if c || d {
                let path = std::env::var("PUDDLE_TEST_LOG").unwrap_or("/dev/null".into());
                let old = std::fs::read_to_string(&path).unwrap_or_default();
                let _ = std::fs::write(&path, old + &format!("click {c} double {d} at {pos:?} sel {}\n", self.sel.len()));
            }
        }
        self.dialogs(&ctx);
        self.keys(&ctx);

        // toasts
        let now = Instant::now();
        self.toasts.retain(|(_, at, _)| now.duration_since(*at) < Duration::from_millis(3200));
        let screen = ctx.content_rect();
        let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::new("toasts")));
        for (i, (msg, at, err)) in self.toasts.iter().rev().enumerate() {
            let age = now.duration_since(*at).as_secs_f32();
            let a = (age / 0.15).min(1.0) * (1.0 - ((age - 2.9) / 0.3).clamp(0.0, 1.0));
            let g = painter.layout_no_wrap(msg.clone(), FontId::proportional(13.5), t.fg);
            let w = g.size().x + 36.0;
            let r = Rect::from_center_size(pos2(screen.center().x + 105.0, screen.max.y - 60.0 - i as f32 * 46.0 + (1.0 - a) * 10.0), vec2(w, 38.0));
            cry_shell::style::panel(&painter, r, 19.0, 0.96 * a);
            if *err {
                painter.circle_filled(pos2(r.min.x + 16.0, r.center().y), 4.0, Color32::from_rgb(255, 100, 110).gamma_multiply(a));
            }
            painter.galley(pos2(r.min.x + if *err { 26.0 } else { 18.0 }, r.center().y - g.size().y / 2.0), g, t.fg.gamma_multiply(a));
            ctx.request_repaint_after(Duration::from_millis(30));
        }
        if self.loading || self.thumb_jobs > 0 || !self.ops.is_empty() {
            ctx.request_repaint_after(Duration::from_millis(60));
        } else {
            ctx.request_repaint_after(Duration::from_millis(1300));
        }
    }
}

fn main() -> eframe::Result {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let pick = Pick::parse(&args);
    if let Some((_, start)) = &pick {
        args = start.iter().cloned().collect();
    }
    if args.iter().any(|a| a == "-h" || a == "--help") {
        println!("{}", include_str!("main.rs").lines().take_while(|l| l.starts_with("//!")).map(|l| l.trim_start_matches("//!").strip_prefix(' ').unwrap_or("")).collect::<Vec<_>>().join("\n"));
        return Ok(());
    }
    // opening a file shows its folder with the file selected
    let select = args.first().map(PathBuf::from).filter(|p| p.is_file()).and_then(|p| std::path::absolute(p).ok());
    let start = args
        .first()
        .map(|a| {
            let a = a.strip_prefix("file://").map(decode_uri).unwrap_or(a.clone());
            let p = PathBuf::from(&a);
            if a.starts_with("trash:") {
                p
            } else if p.is_file() {
                p.parent().map(Path::to_path_buf).unwrap_or(p)
            } else {
                std::path::absolute(&p).unwrap_or(p)
            }
        })
        .unwrap_or_else(home);
    let icon = image::load_from_memory(include_bytes!("../../../assets/puddle-64.png")).ok().map(|i| {
        let i = i.to_rgba8();
        egui::IconData { width: i.width(), height: i.height(), rgba: i.into_raw() }
    });
    let picking = pick.is_some();
    let title = pick.as_ref().map(|(p, _)| p.title.clone()).unwrap_or_else(|| "puddle".into());
    let mut vp = egui::ViewportBuilder::default().with_title(title).with_app_id("puddle").with_inner_size(if picking { [960.0, 620.0] } else { [1080.0, 700.0] }).with_min_inner_size([360.0, 300.0]);
    if let Some(i) = icon {
        vp = vp.with_icon(i);
    }
    let opts = eframe::NativeOptions { viewport: vp, ..Default::default() };
    eframe::run_native("puddle", opts, Box::new(move |cc| {
        let mut f = Files::new(cc, start);
        if let Some(p) = select {
            f.sel.insert(p);
        }
        if let Some((p, _)) = pick {
            f.pick = Some(p);
            f.dirty = true;
        }
        if std::env::var_os("PUDDLE_TEST_TAB").is_some() {
            f.new_tab();
        }
        Ok(Box::new(f))
    }))?;
    // the picker window was closed without choosing
    if picking {
        std::process::exit(1);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn helpers() {
        assert_eq!(decode_uri("/a%20b"), "/a b");
        assert_eq!(uri(Path::new("/a b")), "file:///a%20b");
        let mut v = vec!["f10", "f2", "F1"];
        v.sort_by_key(|s| natural(s));
        assert_eq!(v, vec!["F1", "f2", "f10"]);
    }
}
