#![allow(deprecated)]
//! The Print-key overlay: the frozen screen, dimmed, with tools on top.

use std::{
    path::Path,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use cry_shell::{
    egui::{self, pos2, vec2, Align2, Color32, CursorIcon, FontId, Key, Pos2, Rect, Sense, Stroke, StrokeKind},
    style::{panel, theme},
    Anchor, App, Frame, KeyboardInteractivity, Layer, Spec,
};

use crate::marks::{self, Mark, Tool, COLORS};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Area,
    Window,
    Screen,
    Color,
    Video,
}

impl Mode {
    const ALL: [Mode; 5] = [Mode::Area, Mode::Window, Mode::Screen, Mode::Color, Mode::Video];
    fn label(self) -> &'static str {
        match self {
            Mode::Area => "Area",
            Mode::Window => "Window",
            Mode::Screen => "Screen",
            Mode::Color => "Colour",
            Mode::Video => "Record",
        }
    }
    fn key(self) -> &'static str {
        match self {
            Mode::Area => "R",
            Mode::Window => "W",
            Mode::Screen => "S",
            Mode::Color => "C",
            Mode::Video => "V",
        }
    }
}

/// What happens once the overlay is gone.
pub enum Outcome {
    Picture(image::RgbaImage, crate::Deliver),
    Record([i32; 4]),
}

#[derive(Clone, Copy)]
enum Drag {
    New(Pos2),
    Move(Rect, Pos2),
    Corner(usize, Rect),
    Draw,
}

struct Shot {
    img: image::RgbaImage,
    tex: Option<egui::TextureHandle>,
    mode: Mode,
    /// selection in image pixels
    sel: Option<Rect>,
    drag: Option<Drag>,
    tool: Tool,
    color: usize,
    marks: Vec<Mark>,
    windows: Vec<(u64, [i32; 4], bool)>,
    opened: Instant,
    toast: Option<(String, Instant)>,
    leave_at: Option<Instant>,
    outcome: Arc<Mutex<Option<Outcome>>>,
    exit: bool,
}

pub fn run(file: &Path, output: &str) -> Result<(), String> {
    let img = image::open(file).map_err(|e| format!("{}: {e}", file.display()))?.to_rgba8();
    let _ = std::fs::remove_file(file);
    let windows = crate::monitor(output).map(|m| crate::window_rects(&m, img.width())).unwrap_or_default();
    let outcome = Arc::new(Mutex::new(None));
    let out2 = outcome.clone();
    let start_mode = match std::env::var("CRY_SHOT_MODE").as_deref() {
        Ok("window") => Mode::Window,
        Ok("color") => Mode::Color,
        Ok("record") => Mode::Video,
        _ => Mode::Area,
    };
    let test_sel = std::env::var("CRY_SHOT_SEL").ok().and_then(|s| crate::parse_rect_pub(&s));
    cry_shell::run(move |_| Shot {
        img,
        tex: None,
        mode: start_mode,
        sel: test_sel.map(|r| Rect::from_min_size(pos2(r[0] as f32, r[1] as f32), vec2(r[2] as f32, r[3] as f32))),
        drag: None,
        tool: Tool::Select,
        color: 0,
        marks: test_marks(),
        windows,
        opened: Instant::now(),
        toast: None,
        leave_at: None,
        outcome: out2,
        exit: false,
    })?;
    let done = outcome.lock().unwrap().take();
    match done {
        Some(Outcome::Picture(img, how)) => {
            let saved = crate::deliver(&img, how, None)?;
            let (title, body) = match (&saved, how.copy) {
                (Some(p), true) => ("Screenshot saved and copied", p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default()),
                (Some(p), false) => ("Screenshot saved", p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default()),
                (None, _) => ("Screenshot copied", format!("{} × {} — paste it anywhere", img.width(), img.height())),
            };
            crate::notify(title, &body, saved.as_deref(), saved.as_deref(), saved.is_some());
        }
        Some(Outcome::Record(r)) => {
            // let the overlay vanish from the screen before the first frame
            std::thread::sleep(Duration::from_millis(150));
            let p = crate::record(output, Some(r), None)?;
            eprintln!("recording to {}", p.display());
            crate::notify("Recording", "Press Print to stop", None, None, false);
        }
        None => {}
    }
    Ok(())
}

/// Test hook: CRY_SHOT_MARKS=1 draws a few sample annotations.
fn test_marks() -> Vec<Mark> {
    if std::env::var("CRY_SHOT_MARKS").is_err() {
        return vec![];
    }
    vec![
        Mark { tool: Tool::Box, color: COLORS[0], points: vec![(260.0, 200.0), (560.0, 330.0)], width: 4.0 },
        Mark { tool: Tool::Arrow, color: COLORS[1], points: vec![(700.0, 480.0), (580.0, 350.0)], width: 4.0 },
        Mark { tool: Tool::Marker, color: COLORS[2], points: vec![(280.0, 420.0), (520.0, 420.0)], width: 5.0 },
        Mark { tool: Tool::Hide, color: COLORS[0], points: vec![(620.0, 200.0), (760.0, 260.0)], width: 4.0 },
    ]
}

fn norm(a: Pos2, b: Pos2) -> Rect {
    Rect::from_two_pos(a, b)
}

impl Shot {
    fn full(&self) -> Rect {
        Rect::from_min_size(Pos2::ZERO, vec2(self.img.width() as f32, self.img.height() as f32))
    }

    fn window_at(&self, p: Pos2) -> Option<Rect> {
        self.windows
            .iter()
            .map(|(_, r, _)| Rect::from_min_size(pos2(r[0] as f32, r[1] as f32), vec2(r[2] as f32, r[3] as f32)))
            .filter(|r| r.contains(p))
            .min_by(|a, b| a.area().total_cmp(&b.area()))
            .map(|r| r.intersect(self.full()))
    }

    fn set_mode(&mut self, m: Mode) {
        self.mode = m;
        self.drag = None;
        match m {
            Mode::Screen => {
                self.sel = Some(self.full());
                self.mode = Mode::Area;
            }
            Mode::Window | Mode::Color => self.sel = None,
            _ => {}
        }
    }

    fn finish(&mut self, how: crate::Deliver) {
        let Some(sel) = self.sel else { return };
        let (x, y) = (sel.min.x.round().max(0.0) as u32, sel.min.y.round().max(0.0) as u32);
        let w = (sel.width().round() as u32).clamp(1, self.img.width() - x.min(self.img.width() - 1));
        let h = (sel.height().round() as u32).clamp(1, self.img.height() - y.min(self.img.height() - 1));
        let mut out = image::imageops::crop_imm(&self.img, x, y, w, h).to_image();
        let shifted: Vec<Mark> = self
            .marks
            .iter()
            .map(|m| Mark { points: m.points.iter().map(|p| (p.0 - x as f32, p.1 - y as f32)).collect(), ..m.clone() })
            .collect();
        marks::render(&mut out, &shifted);
        *self.outcome.lock().unwrap() = Some(Outcome::Picture(out, how));
        self.exit = true;
    }

    fn start_recording(&mut self) {
        let r = self.sel.unwrap_or(self.full());
        *self.outcome.lock().unwrap() = Some(Outcome::Record([r.min.x as i32, r.min.y as i32, r.width() as i32, r.height() as i32]));
        self.exit = true;
    }

    fn keys(&mut self, ui: &egui::Ui) {
        let (pressed, mods) = ui.input(|i| {
            let keys: Vec<Key> = i
                .events
                .iter()
                .filter_map(|e| match e {
                    egui::Event::Key { key, pressed: true, .. } => Some(*key),
                    _ => None,
                })
                .collect();
            (keys, i.modifiers)
        });
        for k in pressed {
            let ctrl = mods.ctrl || mods.command;
            match k {
                Key::Escape => {
                    if self.drag.is_some() {
                        self.drag = None;
                    } else {
                        self.exit = true;
                    }
                }
                Key::Enter | Key::Space if self.mode == Mode::Video => self.start_recording(),
                Key::Enter if self.sel.is_some() => self.finish(crate::Deliver { save: true, copy: true }),
                Key::Space if self.sel.is_none() && self.mode == Mode::Area => self.sel = Some(self.full()),
                Key::C if ctrl && self.sel.is_some() => self.finish(crate::Deliver { save: false, copy: true }),
                Key::S if ctrl && self.sel.is_some() => self.finish(crate::Deliver { save: true, copy: false }),
                Key::Z if ctrl => {
                    self.marks.pop();
                }
                _ if ctrl => {}
                Key::R => self.set_mode(Mode::Area),
                Key::W => self.set_mode(Mode::Window),
                Key::S => self.set_mode(Mode::Screen),
                Key::C => self.set_mode(Mode::Color),
                Key::V if self.sel.is_none() || self.mode == Mode::Video => self.set_mode(Mode::Video),
                _ if self.sel.is_some() && self.mode == Mode::Area => {
                    for t in Tool::ALL {
                        if format!("{k:?}") == t.key() {
                            self.tool = t;
                        }
                    }
                    if let Some(n) = [Key::Num1, Key::Num2, Key::Num3, Key::Num4, Key::Num5, Key::Num6].iter().position(|x| *x == k) {
                        self.color = n;
                    }
                }
                _ => {}
            }
        }
    }
}

fn pill_button(ui: &mut egui::Ui, id: &str, rect: Rect, label: &str, hint: &str, on: bool) -> bool {
    let t = theme();
    let r = ui.interact(rect, egui::Id::new("cry-shot").with(id), Sense::click());
    let hover = ui.ctx().animate_bool_with_time(r.id, r.hovered(), 0.12);
    let sel = ui.ctx().animate_bool_with_time(r.id.with("on"), on, 0.18);
    let p = ui.painter();
    if sel > 0.0 {
        p.rect_filled(rect, rect.height() / 2.0, t.accent.gamma_multiply(sel * 0.9));
    }
    if hover > 0.0 && !on {
        p.rect_filled(rect, rect.height() / 2.0, Color32::from_white_alpha((18.0 * hover) as u8));
    }
    let fg = if on { Color32::WHITE } else { t.fg };
    if hint.is_empty() {
        p.text(rect.center(), Align2::CENTER_CENTER, label, FontId::proportional(13.5), fg);
    } else {
        let g = p.layout_no_wrap(label.into(), FontId::proportional(13.5), fg);
        let h = p.layout_no_wrap(hint.into(), FontId::monospace(10.5), fg.gamma_multiply(0.55));
        let total = g.size().x + 6.0 + h.size().x;
        let x = rect.center().x - total / 2.0;
        p.galley(pos2(x, rect.center().y - g.size().y / 2.0), g.clone(), fg);
        p.galley(pos2(x + g.size().x + 6.0, rect.center().y - h.size().y / 2.0 + 1.0), h, fg);
    }
    if r.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    r.clicked()
}

fn text_width(ui: &egui::Ui, s: &str, size: f32) -> f32 {
    ui.painter().layout_no_wrap(s.into(), FontId::proportional(size), Color32::WHITE).size().x
}

impl App for Shot {
    fn spec(&self, _: &str) -> Spec {
        Spec {
            namespace: "cry-shot".into(),
            layer: Layer::Overlay,
            anchor: Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT,
            size: (0, 0),
            exclusive_zone: -1,
            keyboard: KeyboardInteractivity::Exclusive,
            visible: !self.exit,
            ..Default::default()
        }
    }

    fn should_exit(&self) -> bool {
        self.exit || self.leave_at.is_some_and(|t| Instant::now() >= t)
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut Frame) {
        let ctx = ui.ctx().clone();
        let t = theme();
        if self.tex.is_none() {
            let ci = egui::ColorImage::from_rgba_unmultiplied([self.img.width() as usize, self.img.height() as usize], self.img.as_raw());
            let opts = egui::TextureOptions { magnification: egui::TextureFilter::Nearest, minification: egui::TextureFilter::Linear, ..Default::default() };
            self.tex = Some(ctx.load_texture("frozen", ci, opts));
        }
        let tex = self.tex.clone().unwrap();
        let screen = Rect::from_min_size(Pos2::ZERO, frame.size);
        // image pixels per point
        let k = self.img.width() as f32 / frame.size.x.max(1.0);
        let to_scr = |p: Pos2| pos2(p.x / k, p.y / k);
        let to_img = |p: Pos2| pos2(p.x * k, p.y * k);
        let rect_scr = |r: Rect| Rect::from_min_max(to_scr(r.min), to_scr(r.max));

        if self.leave_at.is_none() {
            self.keys(ui);
        }
        // test hook: act as if a button was pressed once the overlay has been up a moment
        if self.opened.elapsed() > Duration::from_millis(1500) {
            match std::env::var("CRY_SHOT_AUTO").as_deref() {
                Ok("both") => self.finish(crate::Deliver { save: true, copy: true }),
                Ok("copy") => self.finish(crate::Deliver { save: false, copy: true }),
                Ok("record") => self.start_recording(),
                _ => {}
            }
        }

        let p = ui.painter().clone();
        p.image(tex.id(), screen, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
        let fade = (self.opened.elapsed().as_secs_f32() / 0.14).min(1.0);
        let dim_a = match self.mode {
            Mode::Color => 40.0,
            _ => 120.0,
        } * fade;
        let dim = Color32::from_black_alpha(dim_a as u8);

        // ─── the background takes the drags ───
        let bg = ui.interact(screen, egui::Id::new("cry-shot").with("bg"), Sense::click_and_drag());
        let hover_img = bg.hover_pos().map(to_img);

        let shown_sel = match (self.mode, self.drag, bg.interact_pointer_pos()) {
            (_, Some(Drag::New(a)), Some(now)) => Some(norm(a, to_img(now))),
            _ => self.sel,
        };

        match self.mode {
            Mode::Area | Mode::Video => {
                if bg.drag_started() {
                    if let Some(at) = bg.interact_pointer_pos().map(to_img) {
                        let grab = 12.0 * k;
                        self.drag = Some(match self.sel {
                            Some(s) if self.mode == Mode::Area && self.tool != Tool::Select && s.contains(at) => {
                                let w = if self.tool == Tool::Hide { 1.0 } else { 4.0 * k.max(1.0) };
                                self.marks.push(Mark { tool: self.tool, color: COLORS[self.color], points: vec![(at.x, at.y)], width: w });
                                Drag::Draw
                            }
                            Some(s) if [s.left_top(), s.right_top(), s.right_bottom(), s.left_bottom()].iter().any(|c| c.distance(at) < grab) => {
                                let i = [s.left_top(), s.right_top(), s.right_bottom(), s.left_bottom()].iter().position(|c| c.distance(at) < grab).unwrap();
                                Drag::Corner(i, s)
                            }
                            Some(s) if s.contains(at) => Drag::Move(s, at),
                            _ => {
                                self.marks.clear();
                                Drag::New(at)
                            }
                        });
                    }
                }
                if let (Some(d), Some(now)) = (self.drag, bg.interact_pointer_pos().map(to_img)) {
                    match d {
                        Drag::Move(orig, from) => {
                            let full = self.full();
                            let mut r = orig.translate(now - from);
                            r = r.translate(vec2((full.min.x - r.min.x).max(0.0) + (full.max.x - r.max.x).min(0.0), (full.min.y - r.min.y).max(0.0) + (full.max.y - r.max.y).min(0.0)));
                            let delta = r.min - self.sel.unwrap_or(orig).min;
                            for m in &mut self.marks {
                                for pt in &mut m.points {
                                    pt.0 += delta.x;
                                    pt.1 += delta.y;
                                }
                            }
                            self.sel = Some(r);
                        }
                        Drag::Corner(i, orig) => {
                            let opposite = [orig.right_bottom(), orig.left_bottom(), orig.left_top(), orig.right_top()][i];
                            self.sel = Some(norm(opposite, now).intersect(self.full()));
                        }
                        Drag::Draw => {
                            if let Some(m) = self.marks.last_mut() {
                                let last = m.last();
                                if m.tool == Tool::Pen || m.tool == Tool::Marker {
                                    if (last.0 - now.x).abs() + (last.1 - now.y).abs() > 1.5 {
                                        m.points.push((now.x, now.y));
                                    }
                                } else {
                                    m.points.truncate(1);
                                    m.points.push((now.x, now.y));
                                }
                            }
                        }
                        Drag::New(_) => {}
                    }
                }
                if bg.drag_stopped() {
                    if let (Some(Drag::New(a)), Some(now)) = (self.drag, bg.interact_pointer_pos().map(to_img)) {
                        let r = norm(a, now).intersect(self.full());
                        if r.width() > 4.0 && r.height() > 4.0 {
                            self.sel = Some(r);
                            self.tool = Tool::Select;
                        }
                    }
                    self.drag = None;
                }
                // a plain click without a drag picks the window under it
                if bg.clicked() && self.drag.is_none() {
                    if let Some(r) = hover_img.and_then(|h| if self.sel.is_some_and(|s| s.contains(h)) { None } else { self.window_at(h) }) {
                        self.sel = Some(r);
                        self.marks.clear();
                    }
                }
                let cur = match (self.drag, self.sel, hover_img) {
                    (Some(Drag::Move(..)), _, _) => CursorIcon::Grabbing,
                    (_, Some(s), Some(h)) if s.contains(h) && self.tool == Tool::Select && self.mode == Mode::Area => CursorIcon::Grab,
                    _ => CursorIcon::Crosshair,
                };
                ctx.set_cursor_icon(cur);
            }
            Mode::Window => {
                ctx.set_cursor_icon(CursorIcon::PointingHand);
                if bg.clicked() {
                    if let Some(r) = hover_img.and_then(|h| self.window_at(h)) {
                        self.sel = Some(r);
                        self.mode = Mode::Area;
                        self.tool = Tool::Select;
                    }
                }
            }
            Mode::Color => {
                ctx.set_cursor_icon(CursorIcon::Crosshair);
                if let (true, Some(h)) = (bg.clicked() || bg.secondary_clicked(), hover_img) {
                    let (x, y) = (h.x.clamp(0.0, self.img.width() as f32 - 1.0) as u32, h.y.clamp(0.0, self.img.height() as f32 - 1.0) as u32);
                    let px = self.img.get_pixel(x, y).0;
                    let text = if bg.secondary_clicked() { format!("rgb({}, {}, {})", px[0], px[1], px[2]) } else { crate::hex(px) };
                    match crate::copy_text(&text) {
                        Ok(()) => self.toast = Some((format!("Copied {text}"), Instant::now())),
                        Err(e) => self.toast = Some((e, Instant::now())),
                    }
                    self.leave_at = Some(Instant::now() + Duration::from_millis(750));
                }
            }
            Mode::Screen => {}
        }

        // ─── dim everything but the selection ───
        let shown = match self.mode {
            Mode::Window => hover_img.and_then(|h| self.window_at(h)),
            _ => shown_sel,
        };
        match shown {
            Some(s) => {
                let s = rect_scr(s);
                p.rect_filled(Rect::from_min_max(screen.min, pos2(screen.max.x, s.min.y)), 0.0, dim);
                p.rect_filled(Rect::from_min_max(pos2(screen.min.x, s.max.y), screen.max), 0.0, dim);
                p.rect_filled(Rect::from_min_max(pos2(screen.min.x, s.min.y), pos2(s.min.x, s.max.y)), 0.0, dim);
                p.rect_filled(Rect::from_min_max(pos2(s.max.x, s.min.y), pos2(screen.max.x, s.max.y)), 0.0, dim);
                let col = if self.mode == Mode::Video { Color32::from_rgb(255, 70, 90) } else { t.accent };
                p.rect_stroke(s, 2.0, Stroke::new(2.0, col), StrokeKind::Outside);
                if matches!(self.mode, Mode::Area | Mode::Video) && !matches!(self.drag, Some(Drag::New(_))) {
                    for c in [s.left_top(), s.right_top(), s.right_bottom(), s.left_bottom()] {
                        p.circle_filled(c, 5.0, Color32::WHITE);
                        p.circle_stroke(c, 5.0, Stroke::new(1.5, col));
                    }
                }
                // size label
                let si = shown.unwrap();
                let label = format!("{} × {}", si.width().round(), si.height().round());
                let lw = text_width(ui, &label, 12.0) + 16.0;
                let ly = if s.min.y > 30.0 { s.min.y - 28.0 } else { s.min.y + 6.0 };
                let lr = Rect::from_min_size(pos2(s.min.x, ly), vec2(lw, 22.0));
                p.rect_filled(lr, 11.0, Color32::from_black_alpha(190));
                p.text(lr.center(), Align2::CENTER_CENTER, label, FontId::monospace(12.0), Color32::WHITE);
            }
            None => {
                p.rect_filled(screen, 0.0, dim);
            }
        }

        // ─── annotations (preview) ───
        if let Some(sel) = self.sel {
            let clip = p.with_clip_rect(rect_scr(sel));
            for m in &self.marks {
                let c = Color32::from_rgb(m.color[0], m.color[1], m.color[2]);
                let w = m.width / k;
                let pts: Vec<Pos2> = m.points.iter().map(|q| to_scr(pos2(q.0, q.1))).collect();
                match m.tool {
                    Tool::Pen => {
                        clip.add(egui::Shape::line(pts.clone(), Stroke::new(w, c)));
                        if pts.len() == 1 {
                            clip.circle_filled(pts[0], w / 2.0, c);
                        }
                    }
                    Tool::Marker => {
                        clip.add(egui::Shape::line(pts, Stroke::new(w * 4.0, c.gamma_multiply(0.4))));
                    }
                    Tool::Arrow if pts.len() > 1 => {
                        let (a, b) = (pts[0], *pts.last().unwrap());
                        clip.line_segment([a, b], Stroke::new(w, c));
                        for h in Mark::arrow_head((a.x, a.y), (b.x, b.y), w) {
                            clip.line_segment([b, pos2(h.0, h.1)], Stroke::new(w, c));
                        }
                    }
                    Tool::Box if pts.len() > 1 => {
                        clip.rect_stroke(Rect::from_two_pos(pts[0], *pts.last().unwrap()), 1.0, Stroke::new(w, c), StrokeKind::Middle);
                    }
                    Tool::Hide if pts.len() > 1 => {
                        let r = Rect::from_two_pos(pts[0], *pts.last().unwrap());
                        // a cheap preview: a coarse checker of the averaged colours
                        let cell = 14.0 / k;
                        let mut y = r.min.y;
                        while y < r.max.y {
                            let mut x = r.min.x;
                            while x < r.max.x {
                                let ip = to_img(pos2(x + cell / 2.0, y + cell / 2.0));
                                let px = self.img.get_pixel((ip.x as u32).min(self.img.width() - 1), (ip.y as u32).min(self.img.height() - 1)).0;
                                clip.rect_filled(Rect::from_min_max(pos2(x, y), pos2((x + cell).min(r.max.x), (y + cell).min(r.max.y))), 0.0, Color32::from_rgb(px[0], px[1], px[2]));
                                x += cell;
                            }
                            y += cell;
                        }
                    }
                    _ => {}
                }
            }
        }

        // ─── colour loupe ───
        if self.mode == Mode::Color && self.leave_at.is_none() {
            if let Some(h) = hover_img {
                let at = to_scr(h);
                let n = 11.0;
                let size = 132.0;
                let mut r = Rect::from_min_size(at + vec2(24.0, 24.0), vec2(size, size));
                if r.max.x > screen.max.x - 8.0 {
                    r = r.translate(vec2(-size - 48.0, 0.0));
                }
                if r.max.y > screen.max.y - 50.0 {
                    r = r.translate(vec2(0.0, -size - 80.0));
                }
                let (iw, ih) = (self.img.width() as f32, self.img.height() as f32);
                let (cx, cy) = (h.x.floor(), h.y.floor());
                let uv = Rect::from_min_max(pos2((cx - (n - 1.0) / 2.0) / iw, (cy - (n - 1.0) / 2.0) / ih), pos2((cx + (n + 1.0) / 2.0) / iw, (cy + (n + 1.0) / 2.0) / ih));
                panel(&p, r.expand(4.0), 14.0, 0.95);
                p.image(tex.id(), r, uv, Color32::WHITE);
                let cell = size / n;
                for i in 1..n as i32 {
                    let o = i as f32 * cell;
                    p.line_segment([pos2(r.min.x + o, r.min.y), pos2(r.min.x + o, r.max.y)], Stroke::new(1.0, Color32::from_black_alpha(40)));
                    p.line_segment([pos2(r.min.x, r.min.y + o), pos2(r.max.x, r.min.y + o)], Stroke::new(1.0, Color32::from_black_alpha(40)));
                }
                let mid = Rect::from_min_size(r.min + vec2(cell * (n - 1.0) / 2.0, cell * (n - 1.0) / 2.0), vec2(cell, cell));
                p.rect_stroke(mid, 0.0, Stroke::new(2.0, Color32::WHITE), StrokeKind::Outside);
                p.rect_stroke(mid.expand(2.0), 0.0, Stroke::new(1.0, Color32::BLACK), StrokeKind::Outside);
                let px = self.img.get_pixel((cx as u32).min(self.img.width() - 1), (cy as u32).min(self.img.height() - 1)).0;
                let info = Rect::from_min_size(pos2(r.min.x - 4.0, r.max.y + 10.0), vec2(size + 8.0, 34.0));
                panel(&p, info, 12.0, 0.95);
                p.rect_filled(Rect::from_center_size(pos2(info.min.x + 20.0, info.center().y), vec2(18.0, 18.0)), 5.0, Color32::from_rgb(px[0], px[1], px[2]));
                p.text(pos2(info.min.x + 36.0, info.center().y), Align2::LEFT_CENTER, crate::hex(px), FontId::monospace(14.0), t.fg);
            }
        }

        // ─── top bar: modes ───
        let mut inputs = vec![screen];
        if self.leave_at.is_none() && !matches!(self.drag, Some(Drag::New(_)) | Some(Drag::Draw)) {
            let bw = 92.0;
            let bar = Rect::from_center_size(pos2(screen.center().x, 40.0), vec2(bw * 5.0 + 12.0 + 44.0, 44.0));
            let drop = (1.0 - fade) * -12.0;
            let bar = bar.translate(vec2(0.0, drop));
            panel(&p, bar, 22.0, 0.94);
            for (i, m) in Mode::ALL.iter().enumerate() {
                let r = Rect::from_min_size(pos2(bar.min.x + 6.0 + i as f32 * bw, bar.min.y + 6.0), vec2(bw - 4.0, 32.0));
                let on = self.mode == *m || (*m == Mode::Screen && self.mode == Mode::Area && self.sel == Some(self.full()));
                let on = on && !(*m == Mode::Area && self.sel == Some(self.full()));
                if pill_button(ui, m.label(), r, m.label(), m.key(), on) {
                    self.set_mode(*m);
                }
            }
            let close = Rect::from_min_size(pos2(bar.max.x - 40.0, bar.min.y + 6.0), vec2(32.0, 32.0));
            if pill_button(ui, "close", close, "✕", "", false) {
                self.exit = true;
            }
            // hint under the bar
            let hint = match (self.mode, self.sel.is_some()) {
                (Mode::Area, false) => "Drag to pick an area · click a window · Space for the whole screen",
                (Mode::Window, _) => "Click a window",
                (Mode::Color, _) => "Click to copy the hex colour · right-click for rgb()",
                (Mode::Video, false) => "Drag an area to record, or press Enter for the whole screen",
                (Mode::Video, true) => "Enter starts recording · Print stops it",
                _ => "",
            };
            if !hint.is_empty() {
                let hw = text_width(ui, hint, 12.5) + 24.0;
                let hr = Rect::from_center_size(pos2(screen.center().x, bar.max.y + 20.0), vec2(hw, 26.0));
                p.rect_filled(hr, 13.0, Color32::from_black_alpha((150.0 * fade) as u8));
                p.text(hr.center(), Align2::CENTER_CENTER, hint, FontId::proportional(12.5), t.fg.gamma_multiply(0.85 * fade));
            }

            // ─── action bar under the selection ───
            if let (Some(sel), true) = (self.sel, self.drag.is_none()) {
                let s = rect_scr(sel);
                let video = self.mode == Mode::Video;
                let width = if video { 250.0 } else { 6.0 * 34.0 + 12.0 + 6.0 * 22.0 + 12.0 + 74.0 + 64.0 + 104.0 + 28.0 };
                let height = 44.0;
                let mut y = s.max.y + 12.0;
                if y + height > screen.max.y - 8.0 {
                    y = (s.min.y - height - 12.0).max(bar.max.y + 40.0);
                    if y + height > s.min.y && s.max.y + 12.0 + height > screen.max.y {
                        y = s.max.y - height - 12.0; // inside, at the bottom
                    }
                }
                let x = (s.center().x - width / 2.0).clamp(8.0, screen.max.x - width - 8.0);
                let ab = Rect::from_min_size(pos2(x, y), vec2(width, height));
                panel(&p, ab, 22.0, 0.95);
                inputs.push(ab);
                let mut cx = ab.min.x + 6.0;
                if video {
                    let r = Rect::from_min_size(pos2(cx, ab.min.y + 6.0), vec2(150.0, 32.0));
                    p.rect_filled(r, 16.0, Color32::from_rgb(230, 50, 75));
                    p.circle_filled(pos2(r.min.x + 20.0, r.center().y), 5.0, Color32::WHITE);
                    let resp = ui.interact(r, egui::Id::new("cry-shot").with("rec"), Sense::click());
                    p.text(pos2(r.min.x + 34.0, r.center().y), Align2::LEFT_CENTER, "Start recording", FontId::proportional(13.5), Color32::WHITE);
                    if resp.clicked() {
                        self.start_recording();
                    }
                    let c = Rect::from_min_size(pos2(r.max.x + 6.0, r.min.y), vec2(82.0, 32.0));
                    if pill_button(ui, "cancel", c, "Cancel", "", false) {
                        self.sel = None;
                    }
                } else {
                    for tool in Tool::ALL {
                        let r = Rect::from_min_size(pos2(cx, ab.min.y + 6.0), vec2(32.0, 32.0));
                        let resp = ui.interact(r, egui::Id::new("cry-shot").with(("tool", tool.label())), Sense::click());
                        let on = self.tool == tool;
                        if on {
                            p.rect_filled(r, 16.0, t.accent.gamma_multiply(0.9));
                        } else if resp.hovered() {
                            p.rect_filled(r, 16.0, Color32::from_white_alpha(18));
                        }
                        draw_tool(&p, r.shrink(8.0), tool, if on { Color32::WHITE } else { t.fg });
                        if resp.clicked() {
                            self.tool = tool;
                        }
                        resp.on_hover_text(format!("{}  ({})", tool.label(), tool.key()));
                        cx += 34.0;
                    }
                    cx += 6.0;
                    p.line_segment([pos2(cx, ab.min.y + 12.0), pos2(cx, ab.max.y - 12.0)], Stroke::new(1.0, Color32::from_white_alpha(30)));
                    cx += 6.0;
                    for (i, c) in COLORS.iter().enumerate() {
                        let center = pos2(cx + 11.0, ab.center().y);
                        let resp = ui.interact(Rect::from_center_size(center, vec2(20.0, 20.0)), egui::Id::new("cry-shot").with(("col", i)), Sense::click());
                        let col = Color32::from_rgb(c[0], c[1], c[2]);
                        p.circle_filled(center, if resp.hovered() { 8.0 } else { 7.0 }, col);
                        if self.color == i {
                            p.circle_stroke(center, 10.0, Stroke::new(2.0, Color32::WHITE));
                        }
                        if resp.clicked() {
                            self.color = i;
                            if self.tool == Tool::Select || self.tool == Tool::Hide {
                                self.tool = Tool::Pen;
                            }
                        }
                        cx += 22.0;
                    }
                    cx += 6.0;
                    p.line_segment([pos2(cx, ab.min.y + 12.0), pos2(cx, ab.max.y - 12.0)], Stroke::new(1.0, Color32::from_white_alpha(30)));
                    cx += 6.0;
                    let r = Rect::from_min_size(pos2(cx, ab.min.y + 6.0), vec2(70.0, 32.0));
                    if pill_button(ui, "copy", r, "Copy", "", false) {
                        self.finish(crate::Deliver { save: false, copy: true });
                    }
                    cx += 74.0;
                    let r = Rect::from_min_size(pos2(cx, ab.min.y + 6.0), vec2(60.0, 32.0));
                    if pill_button(ui, "save", r, "Save", "", false) {
                        self.finish(crate::Deliver { save: true, copy: false });
                    }
                    cx += 64.0;
                    let r = Rect::from_min_size(pos2(cx, ab.min.y + 6.0), vec2(100.0, 32.0));
                    if pill_button(ui, "both", r, "Save + copy", "", true) {
                        self.finish(crate::Deliver { save: true, copy: true });
                    }
                }
            }
        }

        // ─── toast ───
        if let Some((msg, at)) = &self.toast {
            let a = (at.elapsed().as_secs_f32() / 0.12).min(1.0);
            let w = text_width(ui, msg, 14.0) + 36.0;
            let r = Rect::from_center_size(pos2(screen.center().x, screen.center().y + (1.0 - a) * 10.0), vec2(w, 40.0));
            panel(&p, r, 20.0, 0.96 * a);
            p.text(r.center(), Align2::CENTER_CENTER, msg, FontId::proportional(14.0), t.fg.gamma_multiply(a));
        }

        frame.input_rects(inputs);
        if self.exit {
            frame.exit();
        }
        ctx.request_repaint_after(Duration::from_millis(if fade < 1.0 || self.leave_at.is_some() { 8 } else { 250 }));
    }
}

/// Small line icons for the annotation tools.
fn draw_tool(p: &egui::Painter, r: Rect, tool: Tool, c: Color32) {
    let s = Stroke::new(1.8, c);
    match tool {
        Tool::Select => {
            let pts = vec![r.left_top(), pos2(r.left(), r.bottom() - 2.0), pos2(r.left() + 4.5, r.bottom() - 6.0), pos2(r.right() - 1.0, r.top() + 10.5)];
            p.add(egui::Shape::closed_line(pts, s));
        }
        Tool::Pen => {
            let pts: Vec<Pos2> = (0..=12).map(|i| {
                let f = i as f32 / 12.0;
                pos2(r.left() + f * r.width(), r.center().y + (f * 9.0).sin() * r.height() * 0.3)
            }).collect();
            p.add(egui::Shape::line(pts, s));
        }
        Tool::Arrow => {
            p.line_segment([r.left_bottom(), r.right_top()], s);
            p.line_segment([r.right_top(), pos2(r.right() - 6.0, r.top())], s);
            p.line_segment([r.right_top(), pos2(r.right(), r.top() + 6.0)], s);
        }
        Tool::Box => {
            p.rect_stroke(r.shrink(1.0), 2.0, s, StrokeKind::Middle);
        }
        Tool::Marker => {
            p.line_segment([pos2(r.left(), r.center().y + 2.0), pos2(r.right(), r.center().y - 2.0)], Stroke::new(6.0, c.gamma_multiply(0.45)));
            p.line_segment([pos2(r.left(), r.center().y + 2.0), pos2(r.right(), r.center().y - 2.0)], Stroke::new(1.5, c));
        }
        Tool::Hide => {
            let cell = r.width() / 3.0;
            for i in 0..3 {
                for j in 0..3 {
                    if (i + j) % 2 == 0 {
                        p.rect_filled(Rect::from_min_size(r.min + vec2(i as f32 * cell, j as f32 * cell), vec2(cell, cell)), 0.0, c);
                    }
                }
            }
        }
    }
}
