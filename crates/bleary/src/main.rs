//! bleary — a fast image viewer for crywm.
//!
//!   bleary [FILE|FOLDER]...
//!
//! ←/→ or Space/Backspace  previous / next      wheel / + / -   zoom at the cursor
//! 0  fit      1  100 %    double-click  fit ↔ 100 %            drag  move around
//! R / Shift+R  rotate     F / F11  fullscreen  I  info          T  thumbnails
//! S  slideshow            Ctrl+C  copy         W  set as wallpaper
//! Delete  move to trash (Ctrl+Z puts it back)  O  show in folder  Esc / Q  close
#![allow(deprecated)]

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::mpsc::{channel, Receiver, Sender},
    time::{Duration, Instant},
};

use cry_shell::style::{fonts, theme};
use eframe::egui::{self, pos2, vec2, Align2, Color32, ColorImage, CursorIcon, FontId, Key, Pos2, Rect, Sense, Stroke, StrokeKind, TextureHandle, TextureOptions, Vec2};

const EXTS: [&str; 10] = ["png", "jpg", "jpeg", "webp", "gif", "bmp", "ico", "svg", "jfif", "pjpeg"];

pub fn is_image(p: &Path) -> bool {
    p.extension().and_then(|e| e.to_str()).is_some_and(|e| EXTS.contains(&e.to_ascii_lowercase().as_str()))
}

/// A decoded picture (several frames for animated GIFs).
struct Decoded {
    frames: Vec<(ColorImage, u32)>,
    size: [usize; 2],
    format: String,
}

enum Msg {
    Full(PathBuf, Result<Decoded, String>),
    Thumb(PathBuf, Option<ColorImage>),
}

fn decode(path: &Path, max_side: usize) -> Result<Decoded, String> {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    if ext == "svg" {
        let data = std::fs::read(path).map_err(|e| e.to_string())?;
        let tree = resvg::usvg::Tree::from_data(&data, &resvg::usvg::Options::default()).map_err(|e| e.to_string())?;
        let s = tree.size();
        let k = (2048.0 / s.width().max(s.height())).min(8.0);
        let (w, h) = ((s.width() * k).ceil() as u32, (s.height() * k).ceil() as u32);
        let mut pm = resvg::tiny_skia::Pixmap::new(w.max(1), h.max(1)).ok_or("empty svg")?;
        resvg::render(&tree, resvg::tiny_skia::Transform::from_scale(k, k), &mut pm.as_mut());
        let img = ColorImage::from_rgba_premultiplied([w as usize, h as usize], pm.data());
        return Ok(Decoded { size: [s.width() as usize, s.height() as usize], frames: vec![(img, 0)], format: "SVG".into() });
    }
    let fit = |img: image::RgbaImage| -> ColorImage {
        let img = if img.width().max(img.height()) as usize > max_side {
            image::imageops::resize(&img, (img.width() as u64 * max_side as u64 / img.width().max(img.height()) as u64) as u32, (img.height() as u64 * max_side as u64 / img.width().max(img.height()) as u64) as u32, image::imageops::FilterType::Triangle)
        } else {
            img
        };
        ColorImage::from_rgba_unmultiplied([img.width() as usize, img.height() as usize], img.as_raw())
    };
    if ext == "gif" {
        use image::AnimationDecoder;
        let f = std::io::BufReader::new(std::fs::File::open(path).map_err(|e| e.to_string())?);
        let dec = image::codecs::gif::GifDecoder::new(f).map_err(|e| e.to_string())?;
        let frames: Vec<image::Frame> = dec.into_frames().take(500).collect::<Result<_, _>>().map_err(|e| e.to_string())?;
        if frames.len() > 1 {
            let size = [frames[0].buffer().width() as usize, frames[0].buffer().height() as usize];
            let frames = frames
                .into_iter()
                .map(|fr| {
                    let (n, d) = fr.delay().numer_denom_ms();
                    let ms = if d == 0 { 100 } else { (n / d).max(20) };
                    (fit(fr.into_buffer()), ms)
                })
                .collect();
            return Ok(Decoded { frames, size, format: "GIF (animated)".into() });
        }
    }
    let reader = image::ImageReader::open(path).map_err(|e| e.to_string())?.with_guessed_format().map_err(|e| e.to_string())?;
    let format = reader.format().map(|f| format!("{f:?}").to_uppercase()).unwrap_or_default();
    let img = reader.decode().map_err(|e| e.to_string())?;
    let size = [img.width() as usize, img.height() as usize];
    Ok(Decoded { frames: vec![(fit(img.to_rgba8()), 0)], size, format })
}

fn thumb(path: &Path) -> Option<ColorImage> {
    let d = decode(path, 4096).ok()?;
    let (img, _) = d.frames.into_iter().next()?;
    let rgba = image::RgbaImage::from_raw(img.size()[0] as u32, img.size()[1] as u32, img.as_raw().to_vec())?;
    let t = image::imageops::thumbnail(&rgba, 160.min(rgba.width()), (160 * rgba.height() / rgba.width().max(1)).clamp(1, 160));
    Some(ColorImage::from_rgba_unmultiplied([t.width() as usize, t.height() as usize], t.as_raw()))
}

fn list_folder(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir).map(|rd| rd.flatten().map(|e| e.path()).filter(|p| p.is_file() && is_image(p)).collect()).unwrap_or_default();
    v.sort_by_key(|p| natural_key(&p.file_name().unwrap_or_default().to_string_lossy()));
    v
}

/// "img2" before "img10".
pub fn natural_key(s: &str) -> Vec<(u8, u64, String)> {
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

struct Shown {
    path: PathBuf,
    frames: Vec<(TextureHandle, u32)>,
    size: [usize; 2],
    format: String,
    bytes: u64,
    frame: usize,
    frame_at: Instant,
    opened: Instant,
}

struct Viewer {
    files: Vec<PathBuf>,
    idx: usize,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
    ready: HashMap<PathBuf, Result<Decoded, String>>,
    pending: Vec<PathBuf>,
    shown: Option<Shown>,
    error: Option<String>,
    /// None = fit to window
    scale: Option<f32>,
    offset: Vec2,
    rot: u8,
    info: bool,
    strip: bool,
    slideshow: Option<Instant>,
    fullscreen: bool,
    last_move: Instant,
    thumbs: HashMap<PathBuf, Option<TextureHandle>>,
    thumb_jobs: usize,
    thumb_queue: Vec<PathBuf>,
    toast: Option<(String, Instant)>,
    undo: Option<cry_common::trash::Trashed>,
    max_side: usize,
    /// where the picture is drawn (last frame)
    area: Rect,
}

impl Viewer {
    fn new(cc: &eframe::CreationContext, args: Vec<PathBuf>) -> Viewer {
        cc.egui_ctx.set_fonts(fonts());
        let t = theme();
        t.apply(&cc.egui_ctx);
        cc.egui_ctx.all_styles_mut(|s| s.visuals.panel_fill = Color32::from_rgb(10, 10, 13));
        let (files, idx) = match args.as_slice() {
            [] => {
                let d = cry_common::sys::user_dir("PICTURES", "Pictures");
                (list_folder(&d), 0)
            }
            [one] if one.is_dir() => (list_folder(one), 0),
            [one] => {
                let one = std::path::absolute(one).unwrap_or(one.clone());
                let mut v = one.parent().map(list_folder).unwrap_or_default();
                if !v.contains(&one) {
                    v.insert(0, one.clone());
                }
                let i = v.iter().position(|p| *p == one).unwrap_or(0);
                (v, i)
            }
            many => (many.iter().flat_map(|p| if p.is_dir() { list_folder(p) } else { vec![p.clone()] }).collect(), 0),
        };
        let (tx, rx) = channel();
        let max_side = cc.egui_ctx.input(|i| i.max_texture_side).clamp(2048, 16384);
        let mut v = Viewer {
            files,
            idx,
            tx,
            rx,
            ready: HashMap::new(),
            pending: vec![],
            shown: None,
            error: None,
            scale: None,
            offset: Vec2::ZERO,
            rot: 0,
            info: std::env::var("BLEARY_INFO").is_ok(),
            strip: true,
            slideshow: None,
            fullscreen: false,
            last_move: Instant::now(),
            thumbs: HashMap::new(),
            thumb_jobs: 0,
            thumb_queue: vec![],
            toast: None,
            undo: None,
            max_side,
            area: Rect::from_min_size(Pos2::ZERO, vec2(1100.0, 700.0)),
        };
        v.request_around();
        v
    }

    fn current(&self) -> Option<&PathBuf> {
        self.files.get(self.idx)
    }

    fn load(&mut self, p: &Path) {
        if self.ready.contains_key(p) || self.pending.iter().any(|x| x == p) {
            return;
        }
        self.pending.push(p.to_path_buf());
        let (tx, p, max) = (self.tx.clone(), p.to_path_buf(), self.max_side);
        std::thread::spawn(move || {
            let r = decode(&p, max);
            let _ = tx.send(Msg::Full(p, r));
        });
    }

    /// The current picture plus its neighbours, so stepping is instant.
    fn request_around(&mut self) {
        let n = self.files.len();
        if n == 0 {
            return;
        }
        let want: Vec<PathBuf> = [0isize, 1, -1].iter().map(|d| self.files[((self.idx as isize + d).rem_euclid(n as isize)) as usize].clone()).collect();
        for p in &want {
            self.load(p);
        }
        // keep memory bounded: drop decoded pictures far away
        self.ready.retain(|k, _| want.contains(k));
    }

    fn go(&mut self, to: isize) {
        let n = self.files.len();
        if n == 0 {
            return;
        }
        self.idx = (to.rem_euclid(n as isize)) as usize;
        self.scale = None;
        self.offset = Vec2::ZERO;
        self.rot = 0;
        self.error = None;
        self.request_around();
    }

    fn toast(&mut self, s: impl Into<String>) {
        self.toast = Some((s.into(), Instant::now()));
    }

    fn rotate(&mut self, ctx: &egui::Context, cw: bool) {
        self.rot = (self.rot + if cw { 1 } else { 3 }) % 4;
        // rotate the pixels themselves so zoom and pan stay simple
        if let Some(s) = &mut self.shown {
            let Some(Ok(d)) = self.ready.get(&s.path) else { return };
            s.frames = d
                .frames
                .iter()
                .enumerate()
                .map(|(i, (img, ms))| {
                    let rgba = image::RgbaImage::from_raw(img.size()[0] as u32, img.size()[1] as u32, img.as_raw().to_vec()).unwrap();
                    let r = match self.rot {
                        1 => image::imageops::rotate90(&rgba),
                        2 => image::imageops::rotate180(&rgba),
                        3 => image::imageops::rotate270(&rgba),
                        _ => rgba,
                    };
                    let ci = ColorImage::from_rgba_unmultiplied([r.width() as usize, r.height() as usize], r.as_raw());
                    (ctx.load_texture(format!("{}#{i}r{}", s.path.display(), self.rot), ci, TextureOptions::LINEAR), *ms)
                })
                .collect();
        }
        self.scale = None;
        self.offset = Vec2::ZERO;
    }

    fn copy(&mut self) {
        let Some(p) = self.current().cloned() else { return };
        let png = p.extension().is_some_and(|e| e.eq_ignore_ascii_case("png"));
        let file = if png {
            p
        } else {
            let tmp = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir).join(format!("bleary-{}.png", std::process::id()));
            match image::open(&p).map(|i| i.save_with_format(&tmp, image::ImageFormat::Png)) {
                Ok(Ok(())) => tmp,
                _ => return self.toast("Couldn't copy this picture"),
            }
        };
        let r = cry_common::ipc::Client::call(&cry_common::ipc::Request::Clipboard { mime: "image/png".into(), path: file.to_string_lossy().into(), text: String::new() });
        match r {
            Ok(cry_common::ipc::Event::Ok) => self.toast("Copied to the clipboard"),
            _ => self.toast("Copying needs crywm"),
        }
    }

    fn wallpaper(&mut self) {
        let Some(p) = self.current().cloned() else { return };
        let mut cfg = cry_common::config::Config::load().unwrap_or_default();
        cfg.look.wallpaper = p.to_string_lossy().into();
        match cfg.save() {
            Ok(_) => self.toast("Set as wallpaper"),
            Err(e) => self.toast(format!("Couldn't set the wallpaper: {e}")),
        }
    }

    fn trash(&mut self) {
        let Some(p) = self.current().cloned() else { return };
        match cry_common::trash::put(&p) {
            Ok(t) => {
                self.undo = Some(t);
                self.files.remove(self.idx);
                self.ready.remove(&p);
                self.shown = None;
                if self.idx >= self.files.len() && !self.files.is_empty() {
                    self.idx = self.files.len() - 1;
                }
                self.go(self.idx as isize);
                self.toast("Moved to the trash · Ctrl+Z to undo");
            }
            Err(e) => self.toast(format!("Couldn't move it to the trash: {e}")),
        }
    }

    fn undo_trash(&mut self) {
        let Some(t) = self.undo.take() else { return };
        match cry_common::trash::restore(&t) {
            Ok(p) => {
                self.files.insert(self.idx.min(self.files.len()), p);
                self.go(self.idx as isize);
                self.toast("Put back");
            }
            Err(e) => self.toast(format!("Couldn't put it back: {e}")),
        }
    }

    fn keys(&mut self, ctx: &egui::Context) {
        let (keys, mods) = ctx.input(|i| {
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
        for k in keys {
            let ctrl = mods.ctrl || mods.command;
            match k {
                Key::ArrowRight | Key::Space | Key::PageDown | Key::L => self.go(self.idx as isize + 1),
                Key::ArrowLeft | Key::Backspace | Key::PageUp | Key::H => self.go(self.idx as isize - 1),
                Key::Home => self.go(0),
                Key::End => self.go(self.files.len() as isize - 1),
                Key::Plus | Key::Equals => self.zoom_by(ctx, 1.25, None),
                Key::Minus => self.zoom_by(ctx, 0.8, None),
                Key::Num0 => {
                    self.scale = None;
                    self.offset = Vec2::ZERO;
                }
                Key::Num1 => {
                    self.scale = Some(1.0);
                    self.offset = Vec2::ZERO;
                }
                Key::R if !ctrl => self.rotate(ctx, !mods.shift),
                Key::F | Key::F11 => {
                    self.fullscreen = !self.fullscreen;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(self.fullscreen));
                }
                Key::I => self.info = !self.info,
                Key::T => self.strip = !self.strip,
                Key::S if !ctrl => {
                    self.slideshow = if self.slideshow.is_some() { None } else { Some(Instant::now()) };
                    self.toast(if self.slideshow.is_some() { "Slideshow · S to stop" } else { "Slideshow stopped" });
                }
                Key::C if ctrl => self.copy(),
                Key::Z if ctrl => self.undo_trash(),
                Key::W if !ctrl => self.wallpaper(),
                Key::Delete => self.trash(),
                Key::O => {
                    if let Some(dir) = self.current().and_then(|p| p.parent()).map(Path::to_path_buf) {
                        let bin = if cry_common::which("puddle") { "puddle" } else { "xdg-open" };
                        let _ = std::process::Command::new(bin).arg(dir).spawn();
                    }
                }
                Key::Escape => {
                    if self.fullscreen {
                        self.fullscreen = false;
                        ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(false));
                    } else {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                }
                Key::Q => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
                _ => {}
            }
        }
    }

    fn fit_scale(&self, area: Rect) -> f32 {
        let Some(s) = &self.shown else { return 1.0 };
        let sz = s.frames.first().map(|f| f.0.size_vec2()).unwrap_or(vec2(1.0, 1.0));
        (area.width() / sz.x).min(area.height() / sz.y).min(1.0)
    }

    fn zoom_by(&mut self, _ctx: &egui::Context, f: f32, at: Option<Pos2>) {
        let area = self.area;
        let cur = self.scale.unwrap_or_else(|| self.fit_scale(area));
        let new = (cur * f).clamp(0.02, 40.0);
        if let Some(at) = at {
            // keep the point under the cursor still
            let c = area.center() + self.offset;
            let d = at - c;
            self.offset += d - d * (new / cur);
        } else {
            self.offset *= new / cur;
        }
        self.scale = Some(new);
    }

    fn poll(&mut self, ctx: &egui::Context) {
        while let Ok(m) = self.rx.try_recv() {
            match m {
                Msg::Full(p, r) => {
                    self.pending.retain(|x| *x != p);
                    self.ready.insert(p, r);
                }
                Msg::Thumb(p, img) => {
                    self.thumb_jobs -= 1;
                    let tex = img.map(|i| ctx.load_texture(format!("thumb:{}", p.display()), i, TextureOptions::LINEAR));
                    self.thumbs.insert(p, tex);
                }
            }
        }
        // thumbnails: two at a time, nearest first
        while self.thumb_jobs < 2 {
            let Some(p) = self.thumb_queue.pop() else { break };
            if self.thumbs.contains_key(&p) {
                continue;
            }
            self.thumb_jobs += 1;
            self.thumbs.insert(p.clone(), None);
            let tx = self.tx.clone();
            std::thread::spawn(move || {
                let t = thumb(&p);
                let _ = tx.send(Msg::Thumb(p, t));
            });
        }
        let Some(cur) = self.current().cloned() else { return };
        if self.shown.as_ref().is_some_and(|s| s.path == cur) {
            return;
        }
        match self.ready.get(&cur) {
            Some(Ok(d)) => {
                let frames = d.frames.iter().enumerate().map(|(i, (img, ms))| (ctx.load_texture(format!("{}#{i}", cur.display()), img.clone(), TextureOptions::LINEAR), *ms)).collect();
                let bytes = std::fs::metadata(&cur).map(|m| m.len()).unwrap_or(0);
                self.shown = Some(Shown { path: cur.clone(), frames, size: d.size, format: d.format.clone(), bytes, frame: 0, frame_at: Instant::now(), opened: Instant::now() });
                self.error = None;
                let name = cur.file_name().unwrap_or_default().to_string_lossy().to_string();
                ctx.send_viewport_cmd(egui::ViewportCommand::Title(format!("{name} — bleary")));
            }
            Some(Err(e)) => self.error = Some(e.clone()),
            None => self.load(&cur),
        }
    }
}

fn human(b: u64) -> String {
    let u = ["B", "KB", "MB", "GB"];
    let mut v = b as f64;
    let mut i = 0;
    while v >= 1024.0 && i < 3 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 { format!("{b} B") } else { format!("{v:.1} {}", u[i]) }
}

fn round_button(ui: &mut egui::Ui, id: &str, r: Rect, draw: impl FnOnce(&egui::Painter, Rect, Color32), tip: &str) -> bool {
    let t = theme();
    let resp = ui.interact(r, egui::Id::new(("btn", id)), Sense::click());
    let h = ui.ctx().animate_bool_with_time(resp.id, resp.hovered(), 0.12);
    ui.painter().rect_filled(r, r.height() / 2.0, Color32::from_white_alpha((10.0 + 22.0 * h) as u8));
    draw(ui.painter(), r.shrink(9.0), t.fg);
    if resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    resp.on_hover_text(tip).clicked()
}

fn chevron(p: &egui::Painter, r: Rect, c: Color32, left: bool) {
    let (a, b) = if left { (r.right(), r.left() + r.width() * 0.25) } else { (r.left(), r.right() - r.width() * 0.25) };
    let x = (a + b) / 2.0;
    let pts = vec![pos2(x + (a - x) * 0.6, r.top()), pos2(b, r.center().y), pos2(x + (a - x) * 0.6, r.bottom())];
    p.line(pts, Stroke::new(2.0, c));
}

impl eframe::App for Viewer {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.poll(&ctx);
        self.keys(&ctx);
        let t = theme();
        let screen = ui.max_rect();
        let moved = ctx.input(|i| i.pointer.delta() != Vec2::ZERO || i.pointer.any_down());
        if moved {
            self.last_move = Instant::now();
        }
        if let Some(at) = self.slideshow {
            if at.elapsed() > Duration::from_secs(4) {
                self.slideshow = Some(Instant::now());
                self.go(self.idx as isize + 1);
            }
            ctx.request_repaint_after(Duration::from_millis(200));
        }
        let chrome = (self.last_move.elapsed().as_secs_f32() < 2.2 && self.slideshow.is_none()) || std::env::var("BLEARY_CHROME").is_ok();
        let chrome_a = ctx.animate_bool_with_time(egui::Id::new("chrome"), chrome, 0.25);
        let strip_h = if self.strip && self.files.len() > 1 { 92.0 } else { 0.0 };
        let strip_a = ctx.animate_bool_with_time(egui::Id::new("strip"), self.strip && self.files.len() > 1 && chrome, 0.25);
        let area = Rect::from_min_max(screen.min, pos2(screen.max.x, screen.max.y - strip_h * strip_a));
        self.area = area;

        // ─── the picture ───
        let bg = ui.interact(screen, egui::Id::new("canvas"), Sense::click_and_drag());
        if bg.dragged() {
            self.offset += bg.drag_delta();
            if self.scale.is_none() {
                self.scale = Some(self.fit_scale(area));
            }
            ctx.set_cursor_icon(CursorIcon::Grabbing);
        }
        if bg.double_clicked() {
            if self.scale.is_some() {
                self.scale = None;
                self.offset = Vec2::ZERO;
            } else {
                let at = bg.interact_pointer_pos();
                let f = 1.0 / self.fit_scale(area);
                self.zoom_by(&ctx, f, at);
            }
        }
        if bg.hovered() {
            let (scroll, zoom) = ctx.input(|i| (i.smooth_scroll_delta.y, i.zoom_delta()));
            if scroll != 0.0 || zoom != 1.0 {
                let f = if zoom != 1.0 { zoom } else { (scroll / 300.0).exp() };
                self.zoom_by(&ctx, f, ctx.pointer_hover_pos());
            }
        }
        let p = ui.painter().clone();
        p.rect_filled(screen, 0.0, Color32::from_rgb(10, 10, 13));
        let mut shown_scale = 1.0;
        if let Some(s) = &mut self.shown {
            let (tex, ms) = &s.frames[s.frame.min(s.frames.len() - 1)];
            if s.frames.len() > 1 {
                if s.frame_at.elapsed() >= Duration::from_millis(*ms as u64) {
                    s.frame = (s.frame + 1) % s.frames.len();
                    s.frame_at = Instant::now();
                }
                ctx.request_repaint_after(Duration::from_millis(*ms as u64 / 2));
            }
            let sz = tex.size_vec2();
            let fit = (area.width() / sz.x).min(area.height() / sz.y).min(1.0);
            let target = self.scale.unwrap_or(fit);
            let sc = ctx.animate_value_with_time(egui::Id::new("scale"), target, 0.12);
            shown_scale = sc;
            let rect = Rect::from_center_size(area.center() + self.offset, sz * sc);
            let a = (s.opened.elapsed().as_secs_f32() / 0.18).min(1.0);
            if a < 1.0 {
                ctx.request_repaint();
            }
            // checkerboard under transparent pictures
            let vis = rect.intersect(area);
            if vis.is_positive() {
                p.rect_filled(vis, 0.0, Color32::from_gray(38).gamma_multiply(a));
                let cell = 12.0;
                let mut y = (vis.min.y / cell).floor() * cell;
                while y < vis.max.y {
                    let mut x = (vis.min.x / cell).floor() * cell;
                    while x < vis.max.x {
                        if ((x / cell) as i64 + (y / cell) as i64) % 2 == 0 {
                            p.rect_filled(Rect::from_min_size(pos2(x, y), vec2(cell, cell)).intersect(vis), 0.0, Color32::from_gray(48).gamma_multiply(a));
                        }
                        x += cell;
                    }
                    y += cell;
                }
            }
            p.with_clip_rect(area).image(tex.id(), rect, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE.gamma_multiply(a));
        } else if let Some(e) = &self.error {
            p.text(area.center() - vec2(0.0, 12.0), Align2::CENTER_CENTER, "Can't show this picture", FontId::proportional(18.0), t.fg);
            p.text(area.center() + vec2(0.0, 14.0), Align2::CENTER_CENTER, e, FontId::proportional(13.0), t.dim);
        } else if self.files.is_empty() {
            p.text(area.center() - vec2(0.0, 12.0), Align2::CENTER_CENTER, "No pictures here", FontId::proportional(20.0), t.fg);
            p.text(area.center() + vec2(0.0, 16.0), Align2::CENTER_CENTER, "Open one with  bleary FILE  or from puddle", FontId::proportional(13.0), t.dim);
        } else {
            let a = ctx.input(|i| i.time) as f32 * 4.0;
            p.circle_stroke(area.center(), 14.0, Stroke::new(2.5, t.accent.gamma_multiply(0.25)));
            p.add(egui::Shape::line((0..20).map(|i| {
                let f = a + i as f32 * 0.12;
                area.center() + vec2(f.cos(), f.sin()) * 14.0
            }).collect(), Stroke::new(2.5, t.accent)));
            ctx.request_repaint();
        }

        // ─── top bar ───
        if chrome_a > 0.01 {
            let bar = Rect::from_min_size(screen.min, vec2(screen.width(), 56.0)).translate(vec2(0.0, (chrome_a - 1.0) * 20.0));
            let grad = egui::Mesh::default();
            drop(grad);
            for i in 0..14 {
                let y = bar.min.y + i as f32 * 5.0;
                p.rect_filled(Rect::from_min_size(pos2(bar.min.x, y), vec2(bar.width(), 5.0)), 0.0, Color32::from_black_alpha(((150 - i * 10) as f32 * chrome_a) as u8));
            }
            let name = self.current().map(|p| p.file_name().unwrap_or_default().to_string_lossy().to_string()).unwrap_or_default();
            p.text(pos2(bar.min.x + 18.0, bar.center().y - 8.0), Align2::LEFT_CENTER, &name, FontId::proportional(15.0), t.fg.gamma_multiply(chrome_a));
            let sub = match &self.shown {
                Some(s) => format!("{} of {}  ·  {} × {}  ·  {:.0}%", self.idx + 1, self.files.len(), s.size[0], s.size[1], shown_scale * 100.0 * s.frames[0].0.size_vec2().x / if self.rot % 2 == 1 { s.size[1] } else { s.size[0] }.max(1) as f32),
                None => format!("{} of {}", (self.idx + 1).min(self.files.len()), self.files.len()),
            };
            p.text(pos2(bar.min.x + 18.0, bar.center().y + 11.0), Align2::LEFT_CENTER, sub, FontId::proportional(12.0), t.dim.gamma_multiply(chrome_a));
            if chrome_a > 0.5 {
                let mut x = bar.max.x - 14.0;
                let mut btn = |ui: &mut egui::Ui, id: &str, tip: &str, draw: &dyn Fn(&egui::Painter, Rect, Color32)| -> bool {
                    x -= 36.0;
                    let r = Rect::from_min_size(pos2(x, bar.center().y - 16.0), vec2(32.0, 32.0));
                    x -= 4.0;
                    round_button(ui, id, r, |p, r, c| draw(p, r, c), tip)
                };
                if btn(ui, "full", "Fullscreen (F)", &|p, r, c| {
                    for (a, b, d) in [(r.left_top(), vec2(5.0, 0.0), vec2(0.0, 5.0)), (r.right_top(), vec2(-5.0, 0.0), vec2(0.0, 5.0)), (r.left_bottom(), vec2(5.0, 0.0), vec2(0.0, -5.0)), (r.right_bottom(), vec2(-5.0, 0.0), vec2(0.0, -5.0))] {
                        p.line(vec![a + b, a, a + d], Stroke::new(1.8, c));
                    }
                }) {
                    self.fullscreen = !self.fullscreen;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(self.fullscreen));
                }
                if btn(ui, "trash", "Move to trash (Delete)", &|p, r, c| {
                    let s = Stroke::new(1.6, c);
                    p.line_segment([pos2(r.left(), r.top() + 3.0), pos2(r.right(), r.top() + 3.0)], s);
                    p.line(vec![pos2(r.left() + 2.0, r.top() + 4.0), pos2(r.left() + 3.5, r.bottom()), pos2(r.right() - 3.5, r.bottom()), pos2(r.right() - 2.0, r.top() + 4.0)], s);
                    p.line_segment([pos2(r.center().x - 2.0, r.top()), pos2(r.center().x + 2.0, r.top())], s);
                }) {
                    self.trash();
                }
                if btn(ui, "wall", "Set as wallpaper (W)", &|p, r, c| {
                    p.rect_stroke(r, 2.0, Stroke::new(1.6, c), StrokeKind::Inside);
                    p.line(vec![pos2(r.left() + 1.0, r.bottom() - 2.0), pos2(r.left() + 5.0, r.center().y), pos2(r.center().x + 1.0, r.bottom() - 4.0), pos2(r.right() - 4.0, r.top() + 6.0), pos2(r.right() - 1.0, r.bottom() - 2.0)], Stroke::new(1.4, c));
                }) {
                    self.wallpaper();
                }
                if btn(ui, "info", "Info (I)", &|p, r, c| {
                    p.circle_stroke(r.center(), r.width() / 2.0, Stroke::new(1.6, c));
                    p.line_segment([r.center() + vec2(0.0, -1.0), r.center() + vec2(0.0, 4.0)], Stroke::new(1.8, c));
                    p.circle_filled(r.center() + vec2(0.0, -4.0), 1.2, c);
                }) {
                    self.info = !self.info;
                }
                if btn(ui, "rot", "Rotate (R)", &|p, r, c| {
                    let pts: Vec<Pos2> = (0..=16).map(|i| {
                        let a = -0.5 + i as f32 / 16.0 * 4.6;
                        r.center() + vec2(a.cos(), a.sin()) * r.width() / 2.0
                    }).collect();
                    let end = pts[0];
                    p.line(pts, Stroke::new(1.6, c));
                    p.line(vec![end + vec2(-4.0, -1.0), end, end + vec2(0.0, -4.5)], Stroke::new(1.6, c));
                }) {
                    self.rotate(&ctx, true);
                }
                if btn(ui, "fit", "Fit (0)", &|p, r, c| {
                    p.rect_stroke(r.shrink(2.0), 2.0, Stroke::new(1.6, c), StrokeKind::Inside);
                }) {
                    self.scale = None;
                    self.offset = Vec2::ZERO;
                }
            }
        }

        // ─── previous / next ───
        if self.files.len() > 1 && chrome_a > 0.01 {
            for (left, x) in [(true, area.min.x + 16.0), (false, area.max.x - 60.0)] {
                let r = Rect::from_min_size(pos2(x, area.center().y - 22.0), vec2(44.0, 44.0));
                let resp = ui.interact(r, egui::Id::new(("nav", left)), Sense::click());
                let h = ctx.animate_bool_with_time(resp.id, resp.hovered(), 0.12);
                p.circle_filled(r.center(), 22.0, Color32::from_black_alpha(((90.0 + 80.0 * h) * chrome_a) as u8));
                chevron(&p, r.shrink(15.0), t.fg.gamma_multiply(chrome_a), left);
                if resp.clicked() {
                    self.go(self.idx as isize + if left { -1 } else { 1 });
                }
            }
        }

        // ─── film strip ───
        if strip_a > 0.01 {
            let sr = Rect::from_min_max(pos2(screen.min.x, screen.max.y - strip_h * strip_a), screen.max);
            p.rect_filled(sr, 0.0, Color32::from_rgb(14, 14, 18));
            let th = 64.0;
            let gap = 8.0;
            let n = self.files.len();
            let per = th + gap;
            // keep the current one in the middle
            let total = n as f32 * per - gap;
            let target = if total + 32.0 <= sr.width() {
                sr.center().x - total / 2.0
            } else {
                (sr.center().x - (self.idx as f32 * per + th / 2.0)).clamp(sr.max.x - 16.0 - total, sr.min.x + 16.0)
            };
            let x0 = ctx.animate_value_with_time(egui::Id::new("strip-x"), target, 0.2);
            let first = (((sr.min.x - x0) / per).floor().max(0.0)) as usize;
            let last = (((sr.max.x - x0) / per).ceil() as usize + 1).min(n);
            let mut want = vec![];
            for i in first..last {
                let r = Rect::from_min_size(pos2(x0 + i as f32 * per, sr.center().y - th / 2.0), vec2(th, th));
                let path = &self.files[i];
                let resp = ui.interact(r, egui::Id::new(("thumb", i)), Sense::click());
                p.rect_filled(r, 8.0, Color32::from_white_alpha(10));
                match self.thumbs.get(path) {
                    Some(Some(tex)) => {
                        let s = tex.size_vec2();
                        let k = (th / s.x).max(th / s.y);
                        let uv_w = (th / (s.x * k)).min(1.0);
                        let uv_h = (th / (s.y * k)).min(1.0);
                        let uv = Rect::from_center_size(pos2(0.5, 0.5), vec2(uv_w, uv_h));
                        p.add(egui::Shape::Rect(egui::epaint::RectShape::filled(r, 8.0, Color32::WHITE).with_texture(tex.id(), uv)));
                    }
                    Some(None) => {}
                    None => want.push(path.clone()),
                }
                if i == self.idx {
                    p.rect_stroke(r.expand(2.0), 10.0, Stroke::new(2.5, t.accent), StrokeKind::Outside);
                } else if resp.hovered() {
                    p.rect_stroke(r.expand(1.0), 9.0, Stroke::new(1.5, Color32::from_white_alpha(90)), StrokeKind::Outside);
                } else {
                    p.rect_filled(r, 8.0, Color32::from_black_alpha(70));
                }
                if resp.clicked() {
                    self.go(i as isize);
                }
            }
            // nearest to the current picture first (the queue pops from the end)
            want.sort_by_key(|p| std::cmp::Reverse(self.files.iter().position(|f| f == p).map(|i| (i as isize - self.idx as isize).abs()).unwrap_or(0)));
            self.thumb_queue = want;
        }

        // ─── info panel ───
        let info_a = ctx.animate_bool_with_time(egui::Id::new("info"), self.info, 0.2);
        if info_a > 0.01 {
            if let Some(s) = &self.shown {
                let r = Rect::from_min_size(pos2(screen.max.x - 290.0 + (1.0 - info_a) * 30.0, screen.min.y + 70.0), vec2(270.0, 190.0));
                cry_shell::style::panel(&p, r, 14.0, 0.94 * info_a);
                let modified = std::fs::metadata(&s.path).ok().and_then(|m| m.modified().ok()).map(|m| {
                    let secs = m.duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
                    std::process::Command::new("date").arg("-d").arg(format!("@{secs}")).arg("+%d %b %Y, %H:%M").output().ok().and_then(|o| String::from_utf8(o.stdout).ok()).unwrap_or_default().trim().to_string()
                }).unwrap_or_default();
                let rows = [
                    ("Name", s.path.file_name().unwrap_or_default().to_string_lossy().to_string()),
                    ("Size", format!("{} × {} px", s.size[0], s.size[1])),
                    ("File", human(s.bytes)),
                    ("Type", s.format.clone()),
                    ("Modified", modified),
                    ("Folder", s.path.parent().map(|d| d.to_string_lossy().replace(&*cry_common::home().to_string_lossy(), "~")).unwrap_or_default()),
                ];
                for (i, (k, v)) in rows.iter().enumerate() {
                    let y = r.min.y + 22.0 + i as f32 * 27.0;
                    p.text(pos2(r.min.x + 16.0, y), Align2::LEFT_CENTER, *k, FontId::proportional(12.0), t.dim.gamma_multiply(info_a));
                    let v: String = if v.chars().count() > 26 { v.chars().take(25).collect::<String>() + "…" } else { v.clone() };
                    p.text(pos2(r.min.x + 86.0, y), Align2::LEFT_CENTER, v, FontId::proportional(13.0), t.fg.gamma_multiply(info_a));
                }
            }
        }

        // ─── toast ───
        if let Some((msg, at)) = &self.toast {
            let age = at.elapsed().as_secs_f32();
            if age > 2.6 {
                self.toast = None;
            } else {
                let a = (age / 0.15).min(1.0) * (1.0 - ((age - 2.3) / 0.3).clamp(0.0, 1.0));
                let w = ui.painter().layout_no_wrap(msg.clone(), FontId::proportional(14.0), Color32::WHITE).size().x + 36.0;
                let r = Rect::from_center_size(pos2(screen.center().x, area.max.y - 40.0 + (1.0 - a) * 8.0), vec2(w, 38.0));
                cry_shell::style::panel(&p, r, 19.0, 0.95 * a);
                p.text(r.center(), Align2::CENTER_CENTER, msg, FontId::proportional(14.0), t.fg.gamma_multiply(a));
                ctx.request_repaint();
            }
        }
        if chrome_a > 0.0 && chrome_a < 1.0 || strip_a > 0.0 && strip_a < 1.0 {
            ctx.request_repaint();
        } else if chrome {
            ctx.request_repaint_after(Duration::from_millis(2300));
        }
        if !self.pending.is_empty() || self.thumb_jobs > 0 {
            ctx.request_repaint_after(Duration::from_millis(30));
        }
    }
}

fn main() -> eframe::Result {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "-h" || a == "--help") {
        println!("{}", include_str!("main.rs").lines().take_while(|l| l.starts_with("//!")).map(|l| l.trim_start_matches("//!").strip_prefix(' ').unwrap_or("")).collect::<Vec<_>>().join("\n"));
        return Ok(());
    }
    let files: Vec<PathBuf> = args.iter().map(|a| PathBuf::from(a.strip_prefix("file://").unwrap_or(a))).collect();
    let icon = image::load_from_memory(include_bytes!("../../../assets/bleary-64.png")).ok().map(|i| {
        let i = i.to_rgba8();
        egui::IconData { width: i.width(), height: i.height(), rgba: i.into_raw() }
    });
    let mut vp = egui::ViewportBuilder::default().with_title("bleary").with_app_id("bleary").with_inner_size([1100.0, 760.0]).with_min_inner_size([360.0, 260.0]);
    if let Some(i) = icon {
        vp = vp.with_icon(i);
    }
    let opts = eframe::NativeOptions { viewport: vp, ..Default::default() };
    eframe::run_native("bleary", opts, Box::new(move |cc| Ok(Box::new(Viewer::new(cc, files)))))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn natural_order() {
        let mut v = vec!["img10.png", "img2.png", "Img1.png", "b.png", "a.png"];
        v.sort_by_key(|s| natural_key(s));
        assert_eq!(v, vec!["a.png", "b.png", "Img1.png", "img2.png", "img10.png"]);
        assert!(is_image(Path::new("x.JPG")) && !is_image(Path::new("x.txt")));
    }
}
