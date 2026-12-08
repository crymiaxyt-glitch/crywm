//! crywm-setup — crywm's Settings app (categories + search), and with
//! `--wizard` the 10-step first-run setup. Every change is written to the
//! config immediately and crywm live-reloads it.

#![allow(dead_code)]

mod desk;
mod display;
mod extras;
mod store;
mod settings;

use cry_common::{config, walls as wallpaper};

use std::{
    path::PathBuf,
    sync::{
        mpsc::{channel, Receiver, Sender},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};

use cry_common::config::{parse_color, Config, Rule, THEMES};
use eframe::egui::{
    self, Align, Align2, Color32, ColorImage, CornerRadius, FontId, Layout as ELayout, Margin, Pos2, Rect, RichText, Sense,
    Stroke, StrokeKind, TextureHandle, TextureOptions, Vec2,
};

const STEPS: &[(&str, &str)] = &[
    ("Welcome", "Modifier key and your desktop"),
    ("Layout", "How windows are arranged"),
    ("Colors", "Theme and border style"),
    ("Wallpaper", "Real images from GitHub"),
    ("Spacing", "Gaps, borders, corners"),
    ("Effects", "Shadows, glow, motion"),
    ("Apps", "Terminal, launcher, autostart"),
    ("Input", "Keyboard, mouse, touchpad"),
    ("Keybinds", "Every shortcut, editable"),
    ("Done", "Review and finish"),
];

const ICON_PNG: &[u8] = include_bytes!("../../../assets/crywm-128.png");
const ICON_SMALL: &[u8] = include_bytes!("../../../assets/crywm-64.png");

fn hex(s: &str) -> Color32 {
    let c = parse_color(s);
    Color32::from_rgba_unmultiplied((c[0] * 255.0) as u8, (c[1] * 255.0) as u8, (c[2] * 255.0) as u8, (c[3] * 255.0) as u8)
}
fn to_hex(c: Color32) -> String {
    format!("#{:02x}{:02x}{:02x}", c.r(), c.g(), c.b())
}

fn which(cmd: &str) -> bool {
    let bin = cmd.split_whitespace().next().unwrap_or("");
    std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).any(|d| d.join(bin).is_file()))
        .unwrap_or(false)
}

#[derive(Default)]
struct Download {
    running: bool,
    msg: String,
    finished: bool,
}

struct Setup {
    cfg: Config,
    written: String,
    dirty_since: Option<Instant>,
    step: usize,
    icon: TextureHandle,
    terminals: Vec<String>,
    launchers: Vec<String>,
    thumbs: Vec<(PathBuf, Option<TextureHandle>)>,
    thumb_tx: Sender<(PathBuf, ColorImage)>,
    thumb_rx: Receiver<(PathBuf, ColorImage)>,
    packs: Vec<bool>,
    dl: Arc<Mutex<Download>>,
    new_autostart: String,
    new_bind: (String, String),
    new_rule: String,
    bind_filter: String,
    desk: desk::Desk,
    /// the 10-step wizard instead of the settings home
    wizard: bool,
    /// started as `--wizard` (first run): finishing closes the window
    wizard_only: bool,
    nav: settings::Nav,
    display: display::Display,
    /// installed apps that open files (Default apps page), scanned once
    installed: Option<Vec<cry_common::desktop::App>>,
    /// result of the last preset / default-app change
    preset_msg: String,
    /// result of "Check for updates" (filled by a background thread)
    update_msg: std::sync::Arc<std::sync::Mutex<Option<String>>>,
    store: store::Shared,
}

impl Setup {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let cfg = Config::load().unwrap_or_default();
        let written = toml::to_string(&cfg).unwrap_or_default();
        let icon = load_png(&cc.egui_ctx, "icon", ICON_PNG);
        let (thumb_tx, thumb_rx) = channel();
        let terminals = ["foot", "kitty", "alacritty", "wezterm", "ghostty", "konsole", "gnome-terminal"]
            .into_iter()
            .filter(|c| which(c))
            .map(String::from)
            .collect();
        let launchers = ["fuzzel", "wofi --show drun", "rofi -show drun", "tofi-drun --drun-launch=true", "bemenu-run", "anyrun"]
            .into_iter()
            .filter(|c| which(c))
            .map(String::from)
            .collect();
        let mut s = Setup {
            cfg,
            written,
            dirty_since: None,
            step: std::env::var("CRYWM_SETUP_STEP").ok().and_then(|s| s.parse().ok()).unwrap_or(0).min(STEPS.len() + desk::PAGES.len() - 1),
            desk: desk::Desk::new(),
            wizard: false,
            wizard_only: false,
            nav: settings::Nav::default(),
            display: display::Display::default(),
            installed: None,
            preset_msg: String::new(),
            update_msg: Default::default(),
            store: Default::default(),
            icon,
            terminals,
            launchers,
            thumbs: vec![],
            thumb_tx,
            thumb_rx,
            packs: vec![false; wallpaper::PACKS.len()],
            dl: Arc::new(Mutex::new(Download::default())),
            new_autostart: String::new(),
            new_bind: (String::new(), String::new()),
            new_rule: String::new(),
            bind_filter: String::new(),
        };
        // `crywm-setup --page bar` (from the hint banner / cry-cursor)
        let args: Vec<String> = std::env::args().collect();
        s.wizard = args.iter().any(|a| a == "--wizard") || std::env::var_os("CRYWM_SETUP_STEP").is_some();
        s.wizard_only = s.wizard;
        if let Some(i) = args.iter().position(|a| a == "--page") {
            if let Some(p) = args.get(i + 1) {
                s.goto_page(p);
            }
        }
        s.rescan_wallpapers(&cc.egui_ctx);
        style(&cc.egui_ctx, hex(&s.cfg.look.active));
        s
    }

    fn rescan_wallpapers(&mut self, ctx: &egui::Context) {
        let files = wallpaper::collect(&wallpaper::wall_dir().to_string_lossy());
        let known: Vec<PathBuf> = self.thumbs.iter().map(|(p, _)| p.clone()).collect();
        let new: Vec<PathBuf> = files.into_iter().filter(|f| !known.contains(f)).collect();
        for f in &new {
            self.thumbs.push((f.clone(), None));
        }
        let tx = self.thumb_tx.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            for p in new {
                let img = image::ImageReader::open(&p).ok().and_then(|r| r.with_guessed_format().ok()).and_then(|r| r.decode().ok());
                if let Some(img) = img {
                    let t = img.resize_to_fill(256, 144, image::imageops::FilterType::Triangle).to_rgba8();
                    let ci = ColorImage::from_rgba_unmultiplied([t.width() as usize, t.height() as usize], t.as_raw());
                    if tx.send((p, ci)).is_err() {
                        return;
                    }
                    ctx.request_repaint();
                }
            }
        });
    }

    fn goto_page(&mut self, id: &str) {
        if !self.wizard {
            let id = match id.to_lowercase().as_str() {
                "welcome" | "keybinds" | "binds" => "shortcuts".to_string(),
                "monitors" | "monitor" | "outputs" => "display".to_string(),
                "notifications" => "notify".to_string(),
                other => other.to_string(),
            };
            if let Some((c, t)) = settings::find_tab(&id) {
                self.nav.cat = Some(c);
                self.nav.tab = t;
            }
            return;
        }
        if let Some(i) = desk::PAGES.iter().position(|(p, _, _)| *p == id) {
            self.step = STEPS.len() + i;
        } else if let Some(i) = STEPS.iter().position(|(n, _)| n.eq_ignore_ascii_case(id)) {
            self.step = i;
        }
    }

    fn page_id(&self) -> &'static str {
        if !self.wizard {
            return self.nav.tab_id();
        }
        self.step.checked_sub(STEPS.len()).and_then(|i| desk::PAGES.get(i)).map(|p| p.0).unwrap_or("")
    }

    /// Write the config right now (Display → Apply / Revert).
    fn save_now(&mut self) {
        if self.cfg.save().is_ok() {
            self.written = toml::to_string(&self.cfg).unwrap_or_default();
            self.dirty_since = None;
        }
    }

    /// Write the config shortly after the last change; crywm reloads it live.
    fn autosave(&mut self, ctx: &egui::Context) {
        let now = toml::to_string(&self.cfg).unwrap_or_default();
        if now != self.written {
            let since = *self.dirty_since.get_or_insert_with(Instant::now);
            if since.elapsed() > Duration::from_millis(250) {
                if self.cfg.save().is_ok() {
                    self.written = now;
                }
                self.dirty_since = None;
            } else {
                ctx.request_repaint_after(Duration::from_millis(260));
            }
        }
    }
}

fn load_png(ctx: &egui::Context, name: &str, bytes: &[u8]) -> TextureHandle {
    let img = image::load_from_memory(bytes).map(|i| i.to_rgba8()).unwrap_or_default();
    let ci = ColorImage::from_rgba_unmultiplied([img.width() as usize, img.height() as usize], img.as_raw());
    ctx.load_texture(name, ci, TextureOptions::LINEAR)
}

fn style(ctx: &egui::Context, accent: Color32) {
    ctx.all_styles_mut(|s| {
        s.visuals = egui::Visuals::dark();
        let v = &mut s.visuals;
        v.panel_fill = Color32::from_rgb(12, 12, 14);
        v.window_fill = Color32::from_rgb(18, 18, 21);
        v.extreme_bg_color = Color32::from_rgb(8, 8, 10);
        v.faint_bg_color = Color32::from_rgb(22, 22, 26);
        v.selection.bg_fill = accent.gamma_multiply(0.35);
        v.selection.stroke = Stroke::new(1.0, accent);
        v.hyperlink_color = accent;
        for w in [&mut v.widgets.inactive, &mut v.widgets.hovered, &mut v.widgets.active, &mut v.widgets.noninteractive, &mut v.widgets.open] {
            w.corner_radius = CornerRadius::same(8);
        }
        v.widgets.inactive.weak_bg_fill = Color32::from_rgb(28, 28, 33);
        v.widgets.inactive.bg_fill = Color32::from_rgb(28, 28, 33);
        v.widgets.hovered.weak_bg_fill = Color32::from_rgb(40, 40, 47);
        v.widgets.hovered.bg_stroke = Stroke::new(1.0, accent.gamma_multiply(0.6));
        v.widgets.active.weak_bg_fill = accent.gamma_multiply(0.5);
        s.spacing.item_spacing = Vec2::new(10.0, 10.0);
        s.spacing.button_padding = Vec2::new(14.0, 7.0);
        s.spacing.slider_width = 260.0;
        s.text_styles.insert(egui::TextStyle::Body, FontId::proportional(15.0));
        s.text_styles.insert(egui::TextStyle::Button, FontId::proportional(15.0));
        s.text_styles.insert(egui::TextStyle::Heading, FontId::proportional(28.0));
        s.text_styles.insert(egui::TextStyle::Small, FontId::proportional(12.5));
    });
}

/// A clickable card; returns true when clicked.
fn card(ui: &mut egui::Ui, selected: bool, accent: Color32, size: Vec2, paint: impl FnOnce(&egui::Painter, Rect)) -> bool {
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let p = ui.painter_at(rect);
    let bg = if selected {
        accent.gamma_multiply(0.14)
    } else if resp.hovered() {
        Color32::from_rgb(30, 30, 36)
    } else {
        Color32::from_rgb(22, 22, 26)
    };
    p.rect_filled(rect, 14, bg);
    let stroke = if selected { Stroke::new(2.0, accent) } else { Stroke::new(1.0, Color32::from_rgb(45, 45, 52)) };
    p.rect_stroke(rect, 14, stroke, StrokeKind::Inside);
    paint(&p, rect.shrink(14.0));
    resp.clicked()
}

fn section(ui: &mut egui::Ui, title: &str) {
    ui.add_space(6.0);
    ui.label(RichText::new(title.to_uppercase()).size(12.0).color(Color32::from_gray(120)).strong());
}

fn row(ui: &mut egui::Ui, label: &str, add: impl FnOnce(&mut egui::Ui)) {
    ui.horizontal(|ui| {
        ui.add_sized([190.0, 22.0], egui::Label::new(RichText::new(label).color(Color32::from_gray(200))));
        add(ui);
    });
}

/// Mini layout diagram for the layout cards.
fn draw_layout(p: &egui::Painter, r: Rect, kind: &str, accent: Color32) {
    let g = 4.0;
    let fill = Color32::from_rgb(50, 50, 58);
    let a = r;
    let mut rects: Vec<Rect> = vec![];
    match kind {
        "tile" => {
            let mw = a.width() * 0.55;
            rects.push(Rect::from_min_size(a.min, Vec2::new(mw - g / 2.0, a.height())));
            let h = (a.height() - 2.0 * g) / 3.0;
            for i in 0..3 {
                rects.push(Rect::from_min_size(Pos2::new(a.min.x + mw + g / 2.0, a.min.y + i as f32 * (h + g)), Vec2::new(a.width() - mw - g / 2.0, h)));
            }
        }
        "dwindle" => {
            let mut rest = a;
            for i in 0..4 {
                if i == 3 {
                    rects.push(rest);
                    break;
                }
                if i % 2 == 0 {
                    let w = (rest.width() - g) * if i == 0 { 0.55 } else { 0.5 };
                    rects.push(Rect::from_min_size(rest.min, Vec2::new(w, rest.height())));
                    rest = Rect::from_min_max(Pos2::new(rest.min.x + w + g, rest.min.y), rest.max);
                } else {
                    let h = (rest.height() - g) * 0.5;
                    rects.push(Rect::from_min_size(rest.min, Vec2::new(rest.width(), h)));
                    rest = Rect::from_min_max(Pos2::new(rest.min.x, rest.min.y + h + g), rest.max);
                }
            }
        }
        "grid" => {
            let w = (a.width() - g) / 2.0;
            let h = (a.height() - g) / 2.0;
            for i in 0..4 {
                rects.push(Rect::from_min_size(Pos2::new(a.min.x + (i % 2) as f32 * (w + g), a.min.y + (i / 2) as f32 * (h + g)), Vec2::new(w, h)));
            }
        }
        "center" => {
            let side = a.width() * 0.22;
            let mw = a.width() - 2.0 * side - 2.0 * g;
            rects.push(Rect::from_min_size(Pos2::new(a.min.x + side + g, a.min.y), Vec2::new(mw, a.height())));
            let h = (a.height() - g) / 2.0;
            for (x, k) in [(a.min.x, 2), (a.max.x - side, 2)] {
                for i in 0..k {
                    rects.push(Rect::from_min_size(Pos2::new(x, a.min.y + i as f32 * (h + g)), Vec2::new(side, h)));
                }
            }
        }
        "monocle" => {
            rects.push(a.shrink2(Vec2::new(0.0, 0.0)));
        }
        _ => {
            rects.push(Rect::from_min_size(a.min + Vec2::new(4.0, 6.0), a.size() * 0.55));
            rects.push(Rect::from_min_size(a.min + a.size() * 0.32, a.size() * 0.6));
        }
    }
    for (i, rc) in rects.iter().enumerate() {
        p.rect_filled(*rc, 5, fill);
        let s = if i == 0 { Stroke::new(1.5, accent) } else { Stroke::new(1.0, Color32::from_rgb(80, 80, 90)) };
        p.rect_stroke(*rc, 5, s, StrokeKind::Inside);
    }
}

impl eframe::App for Setup {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        while let Ok((p, img)) = self.thumb_rx.try_recv() {
            let tex = ctx.load_texture(p.to_string_lossy(), img, TextureOptions::LINEAR);
            if let Some(t) = self.thumbs.iter_mut().find(|(q, _)| *q == p) {
                t.1 = Some(tex);
            }
        }
        if std::mem::take(&mut self.dl.lock().unwrap().finished) {
            self.rescan_wallpapers(&ctx);
        }
        let accent = hex(&self.cfg.look.active);
        let accent2 = if self.cfg.look.active_gradient.is_empty() { accent } else { hex(&self.cfg.look.active_gradient) };

        if !self.wizard {
            self.settings_ui(ui, accent, accent2);
            style(&ctx, accent);
            self.autosave(&ctx);
            let page = self.page_id();
            self.desk.sync(page);
            if self.desk.cursor_dl.lock().unwrap().busy.is_some() {
                ctx.request_repaint_after(std::time::Duration::from_millis(300));
            }
            return;
        }

        // ── sidebar ──
        egui::Panel::left("steps")
            .exact_size(230.0)
            .resizable(false)
            .frame(egui::Frame::NONE.fill(Color32::from_rgb(8, 8, 10)).inner_margin(Margin::symmetric(18, 22)))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.add(egui::Image::new(&self.icon).fit_to_exact_size(Vec2::splat(40.0)));
                    ui.vertical(|ui| {
                        ui.label(RichText::new("crywm").size(22.0).strong().color(Color32::WHITE));
                        ui.label(RichText::new("setup").size(13.0).color(Color32::from_gray(130)));
                    });
                });
                ui.add_space(18.0);
                egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                for (i, (name, sub)) in STEPS.iter().enumerate() {
                    let cur = i == self.step;
                    let done = i < self.step;
                    let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 40.0), Sense::click());
                    let p = ui.painter();
                    if cur {
                        p.rect_filled(rect, 10, accent.gamma_multiply(0.13));
                    } else if resp.hovered() {
                        p.rect_filled(rect, 10, Color32::from_rgb(20, 20, 24));
                    }
                    let c = rect.left_center() + Vec2::new(16.0, 0.0);
                    if done {
                        p.circle_filled(c, 10.0, accent);
                        let s = Stroke::new(2.0, Color32::BLACK);
                        p.line_segment([c + Vec2::new(-4.5, 0.5), c + Vec2::new(-1.0, 4.0)], s);
                        p.line_segment([c + Vec2::new(-1.0, 4.0), c + Vec2::new(5.0, -3.5)], s);
                    } else {
                        p.circle_stroke(c, 10.0, Stroke::new(1.5, if cur { accent } else { Color32::from_gray(70) }));
                        p.text(c, Align2::CENTER_CENTER, format!("{}", i + 1), FontId::proportional(11.0), if cur { accent } else { Color32::from_gray(120) });
                    }
                    p.text(rect.left_center() + Vec2::new(36.0, -8.0), Align2::LEFT_CENTER, name, FontId::proportional(14.5), if cur { Color32::WHITE } else { Color32::from_gray(170) });
                    p.text(rect.left_center() + Vec2::new(36.0, 9.0), Align2::LEFT_CENTER, sub, FontId::proportional(11.5), Color32::from_gray(100));
                    if resp.clicked() {
                        self.step = i;
                    }
                }
                ui.add_space(14.0);
                ui.label(RichText::new("DESKTOP").size(11.5).strong().color(Color32::from_gray(110)));
                ui.add_space(4.0);
                for (k, (id, name, _sub)) in desk::PAGES.iter().enumerate() {
                    let i = STEPS.len() + k;
                    let cur = i == self.step;
                    let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 32.0), Sense::click());
                    let p = ui.painter();
                    if cur {
                        p.rect_filled(rect, 10, accent.gamma_multiply(0.13));
                    } else if resp.hovered() {
                        p.rect_filled(rect, 10, Color32::from_rgb(20, 20, 24));
                    }
                    let on = *id == "components" || *id == "cursor" || self.cfg.components.get(id);
                    let c = rect.left_center() + Vec2::new(16.0, 0.0);
                    if on {
                        p.circle_filled(c, 4.0, if cur { accent } else { Color32::from_gray(150) });
                    } else {
                        p.circle_stroke(c, 4.0, Stroke::new(1.2, Color32::from_gray(80)));
                    }
                    p.text(rect.left_center() + Vec2::new(36.0, 0.0), Align2::LEFT_CENTER, name, FontId::proportional(14.0), if cur { Color32::WHITE } else { Color32::from_gray(170) });
                    if resp.clicked() {
                        self.step = i;
                    }
                }
                ui.add_space(12.0);
                ui.label(RichText::new("changes apply live").size(12.0).color(accent));
                });
            });

        // ── footer ──
        egui::Panel::bottom("nav")
            .exact_size(66.0)
            .frame(egui::Frame::NONE.fill(Color32::from_rgb(12, 12, 14)).inner_margin(Margin::symmetric(26, 14)))
            .show(ui, |ui| {
                if self.step >= STEPS.len() {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(format!("saved to {}", cry_common::apps::dir().display())).color(Color32::from_gray(120)));
                        ui.with_layout(ELayout::right_to_left(Align::Center), |ui| {
                            let done = egui::Button::new(RichText::new("Close").color(Color32::BLACK).strong()).fill(accent);
                            if ui.add_sized([110.0, 36.0], done).clicked() {
                                let _ = self.cfg.save();
                                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                            }
                        });
                    });
                    return;
                }
                ui.horizontal(|ui| {
                    // progress bar
                    let (rect, _) = ui.allocate_exact_size(Vec2::new(220.0, 6.0), Sense::hover());
                    let p = ui.painter();
                    p.rect_filled(rect, 3, Color32::from_rgb(35, 35, 40));
                    let f = (self.step + 1) as f32 / STEPS.len() as f32;
                    p.rect_filled(Rect::from_min_size(rect.min, Vec2::new(rect.width() * f, rect.height())), 3, accent);
                    ui.label(RichText::new(format!("{} / {}", self.step + 1, STEPS.len())).color(Color32::from_gray(120)));
                    ui.with_layout(ELayout::right_to_left(Align::Center), |ui| {
                        if self.step + 1 < STEPS.len() {
                            let next = egui::Button::new(RichText::new("Next").color(Color32::BLACK).strong()).fill(accent);
                            if ui.add_sized([120.0, 36.0], next).clicked() {
                                self.step += 1;
                            }
                        } else {
                            let fin = egui::Button::new(RichText::new("Save & finish").color(Color32::BLACK).strong()).fill(accent);
                            if ui.add_sized([150.0, 36.0], fin).clicked() {
                                self.save_now();
                                if self.wizard_only {
                                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                                } else {
                                    self.wizard = false;
                                }
                            }
                        }
                        if self.step > 0 && ui.add_sized([100.0, 36.0], egui::Button::new("Back")).clicked() {
                            self.step -= 1;
                        }
                    });
                });
            });

        // ── page ──
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(Color32::from_rgb(12, 12, 14)).inner_margin(Margin::symmetric(34, 26)))
            .show(ui, |ui| {
                let (title, sub) = if self.step < STEPS.len() {
                    STEPS[self.step]
                } else {
                    let p = desk::PAGES[self.step - STEPS.len()];
                    (p.1, p.2)
                };
                ui.label(RichText::new(title).heading().strong().color(Color32::WHITE));
                ui.label(RichText::new(sub).size(15.0).color(Color32::from_gray(140)));
                ui.add_space(16.0);
                egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| match self.step {
                    0 => self.page_welcome(ui, accent),
                    1 => self.page_layout(ui, accent),
                    2 => self.page_colors(ui, accent, accent2),
                    3 => self.page_wallpaper(ui, accent),
                    4 => self.page_spacing(ui, accent, accent2),
                    5 => self.page_effects(ui),
                    6 => self.page_apps(ui),
                    7 => self.page_input(ui),
                    8 => self.page_binds(ui),
                    9 => self.page_done(ui, accent),
                    _ => match self.page_id() {
                        "components" => self.page_components(ui, accent),
                        "bar" => self.page_bar(ui, accent),
                        "dock" => self.page_dock(ui, accent),
                        "notify" => self.page_notify(ui, accent),
                        "osd" => self.page_osd(ui, accent),
                        "launcher" => self.page_launcher(ui, accent),
                        "power" => self.page_power(ui, accent),
                        _ => self.page_cursor(ui, accent),
                    },
                });
            });

        style(&ctx, accent);
        self.autosave(&ctx);
        let page = self.page_id();
        self.desk.sync(page);
        if self.desk.cursor_dl.lock().unwrap().busy.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(300));
        }
    }
}

impl Setup {
    fn page_welcome(&mut self, ui: &mut egui::Ui, accent: Color32) {
        ui.horizontal(|ui| {
            ui.add(egui::Image::new(&self.icon).fit_to_exact_size(Vec2::splat(96.0)));
            ui.vertical(|ui| {
                ui.add_space(14.0);
                ui.label(RichText::new("Welcome to crywm").size(22.0).strong());
                ui.label(RichText::new("A fast, good-looking tiling Wayland compositor. Ten quick steps and it's yours.\nEverything you change here is applied to crywm immediately.").color(Color32::from_gray(160)));
            });
        });
        ui.add_space(20.0);
        section(ui, "modifier key — every shortcut starts with it");
        ui.horizontal(|ui| {
            for (id, name, desc) in [("super", "Super", "the Windows key, recommended"), ("alt", "Alt", "handy when nesting crywm in another desktop")] {
                let sel = self.cfg.general.modkey == id;
                if card(ui, sel, accent, Vec2::new(300.0, 110.0), |p, r| {
                    p.text(r.left_top(), Align2::LEFT_TOP, name, FontId::proportional(26.0), Color32::WHITE);
                    p.text(r.left_bottom(), Align2::LEFT_BOTTOM, desc, FontId::proportional(13.0), Color32::from_gray(150));
                }) {
                    self.cfg.general.modkey = id.into();
                }
            }
        });
        ui.add_space(16.0);
        self.desktop_presets(ui, accent);
    }

    fn page_layout(&mut self, ui: &mut egui::Ui, accent: Color32) {
        section(ui, "default layout — switch any time with mod+Tab");
        let items = [
            ("tile", "Tile", "master + stack"),
            ("dwindle", "Dwindle", "fibonacci spiral"),
            ("grid", "Grid", "even tiles"),
            ("center", "Center", "master in the middle"),
            ("monocle", "Monocle", "one at a time"),
            ("float", "Float", "free windows"),
        ];
        ui.horizontal_wrapped(|ui| {
            for (id, name, desc) in items {
                let sel = self.cfg.general.layout == id;
                if card(ui, sel, accent, Vec2::new(200.0, 170.0), |p, r| {
                    let d = Rect::from_min_size(r.min, Vec2::new(r.width(), 96.0));
                    draw_layout(p, d, id, accent);
                    p.text(Pos2::new(r.min.x, r.max.y - 18.0), Align2::LEFT_CENTER, name, FontId::proportional(16.0), Color32::WHITE);
                    p.text(Pos2::new(r.min.x, r.max.y), Align2::LEFT_BOTTOM, desc, FontId::proportional(12.0), Color32::from_gray(140));
                }) {
                    self.cfg.general.layout = id.into();
                }
            }
        });
        section(ui, "behaviour");
        row(ui, "master size", |ui| {
            ui.add(egui::Slider::new(&mut self.cfg.general.master_ratio, 0.2..=0.8).fixed_decimals(2));
        });
        row(ui, "new windows open", |ui| {
            for (id, n) in [("after", "after focused"), ("end", "at the end"), ("master", "as master")] {
                if ui.selectable_label(self.cfg.general.new_window == id, n).clicked() {
                    self.cfg.general.new_window = id.into();
                }
            }
        });
        row(ui, "smart gaps", |ui| {
            ui.checkbox(&mut self.cfg.look.smart_gaps, "no gaps or border for a lone window");
        });
    }

    fn page_colors(&mut self, ui: &mut egui::Ui, accent: Color32, accent2: Color32) {
        section(ui, "theme");
        ui.horizontal_wrapped(|ui| {
            for t in THEMES {
                let sel = self.cfg.look.theme == t.id;
                if card(ui, sel, accent, Vec2::new(200.0, 92.0), |p, r| {
                    let name = t.name.split_whitespace().next().unwrap_or(t.id);
                    p.text(r.left_top(), Align2::LEFT_TOP, name, FontId::proportional(16.0), Color32::WHITE);
                    let y = r.max.y - 22.0;
                    for (i, c) in [t.active, t.accent2, t.inactive, t.bg, t.bg2].iter().enumerate() {
                        let rc = Rect::from_min_size(Pos2::new(r.min.x + i as f32 * 32.0, y), Vec2::new(26.0, 22.0));
                        p.rect_filled(rc, 6, hex(c));
                    }
                }) {
                    let l = &mut self.cfg.look;
                    l.theme = t.id.into();
                    l.active = t.active.into();
                    l.inactive = t.inactive.into();
                    l.background = t.bg.into();
                    l.background2 = t.bg2.into();
                    if !l.active_gradient.is_empty() {
                        l.active_gradient = t.accent2.into();
                    }
                }
            }
            // themes from the plugin store
            for m in cry_common::store::installed().into_iter().filter(|m| m.kind == "theme") {
                let Some(t) = m.theme.clone() else { continue };
                let sel = self.cfg.look.theme == m.id;
                if card(ui, sel, accent, Vec2::new(200.0, 92.0), |p, r| {
                    p.text(r.left_top(), Align2::LEFT_TOP, &m.name, FontId::proportional(16.0), Color32::WHITE);
                    p.text(r.left_top() + Vec2::new(0.0, 22.0), Align2::LEFT_TOP, "from the store", FontId::proportional(11.5), Color32::from_gray(130));
                    let y = r.max.y - 22.0;
                    for (i, c) in [&t.active, &t.accent2, &t.inactive, &t.bg, &t.bg2].iter().enumerate() {
                        let rc = Rect::from_min_size(Pos2::new(r.min.x + i as f32 * 32.0, y), Vec2::new(26.0, 22.0));
                        p.rect_filled(rc, 6, hex(c));
                    }
                }) {
                    let _ = cry_common::store::apply(&mut self.cfg, &m);
                }
            }
        });
        section(ui, "fine tune");
        let color_row = |ui: &mut egui::Ui, label: &str, val: &mut String| {
            row(ui, label, |ui| {
                let mut c = hex(val);
                if ui.color_edit_button_srgba(&mut c).changed() {
                    *val = to_hex(c);
                }
                ui.label(RichText::new(val.as_str()).monospace().color(Color32::from_gray(140)));
            });
        };
        color_row(ui, "focused border", &mut self.cfg.look.active);
        color_row(ui, "unfocused border", &mut self.cfg.look.inactive);
        let mut grad = !self.cfg.look.active_gradient.is_empty();
        row(ui, "gradient border", |ui| {
            if ui.checkbox(&mut grad, "blend into a second color").changed() {
                self.cfg.look.active_gradient = if grad { to_hex(accent2) } else { String::new() };
                if grad && self.cfg.look.active_gradient == self.cfg.look.active {
                    self.cfg.look.active_gradient = "#c77dff".into();
                }
            }
        });
        if grad {
            color_row(ui, "second color", &mut self.cfg.look.active_gradient);
            row(ui, "angle", |ui| {
                ui.add(egui::Slider::new(&mut self.cfg.look.gradient_angle, 0.0..=360.0).suffix("°"));
            });
            row(ui, "spin", |ui| {
                ui.add(egui::Slider::new(&mut self.cfg.look.gradient_spin, 0.0..=360.0).suffix("°/s"));
                ui.label(RichText::new("0 = still").small().color(Color32::from_gray(110)));
            });
        }
        let _ = accent;
    }

    fn page_wallpaper(&mut self, ui: &mut egui::Ui, accent: Color32) {
        section(ui, &format!("download packs from github.com/{}", wallpaper::REPO));
        ui.horizontal_wrapped(|ui| {
            for (i, (p, d)) in wallpaper::PACKS.iter().enumerate() {
                let have = wallpaper::wall_dir().join(p).is_dir();
                let label = if have { RichText::new(*p).color(accent) } else { RichText::new(*p) };
                ui.toggle_value(&mut self.packs[i], label).on_hover_text(if have { format!("{d} (downloaded)") } else { d.to_string() });
            }
        });
        ui.horizontal(|ui| {
            let running = self.dl.lock().unwrap().running;
            let chosen: Vec<String> = wallpaper::PACKS
                .iter()
                .zip(&self.packs)
                .filter(|(_, s)| **s)
                .map(|((p, _), _)| p.to_string())
                .collect();
            let btn = egui::Button::new(RichText::new(if running { "downloading..." } else { "Download selected" }).color(Color32::BLACK).strong()).fill(accent);
            if ui.add_enabled(!running && !chosen.is_empty(), btn).clicked() {
                let dl = self.dl.clone();
                let ctx = ui.ctx().clone();
                {
                    let mut d = dl.lock().unwrap();
                    d.running = true;
                    d.msg = format!("fetching {} ...", chosen.join(", "));
                }
                std::thread::spawn(move || {
                    let r = wallpaper::download(&chosen, 12);
                    let mut d = dl.lock().unwrap();
                    d.running = false;
                    d.finished = true;
                    d.msg = match r {
                        Ok(n) => format!("Done: {n} new wallpapers"),
                        Err(e) => format!("Failed: {e}"),
                    };
                    ctx.request_repaint();
                });
                self.packs.iter_mut().for_each(|s| *s = false);
            }
            if running {
                ui.spinner();
            }
            ui.label(RichText::new(self.dl.lock().unwrap().msg.clone()).color(Color32::from_gray(160)));
        });

        section(ui, "your wallpapers — click one to use it");
        let all = wallpaper::wall_dir().to_string_lossy().replace(&std::env::var("HOME").unwrap_or_default(), "~");
        ui.horizontal(|ui| {
            let shuffle = self.cfg.look.wallpaper == all;
            if ui.selectable_label(shuffle, "shuffle all").clicked() {
                self.cfg.look.wallpaper = all.clone();
            }
            if ui.selectable_label(self.cfg.look.wallpaper.is_empty(), "gradient only").clicked() {
                self.cfg.look.wallpaper.clear();
            }
            ui.label("rotate every");
            ui.add(egui::Slider::new(&mut self.cfg.look.wallpaper_minutes, 0..=120).suffix(" min"));
        });
        if self.thumbs.is_empty() {
            ui.label(RichText::new("No wallpapers yet — pick a few packs above.").color(Color32::from_gray(130)));
        }
        let cur = wallpaper::expand(&self.cfg.look.wallpaper);
        let mut delete = None;
        ui.label(RichText::new("right-click a wallpaper you don't like to delete it").small().color(Color32::from_gray(110)));
        ui.horizontal_wrapped(|ui| {
            for (path, tex) in &self.thumbs {
                let size = Vec2::new(192.0, 108.0);
                let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
                let p = ui.painter_at(rect);
                match tex {
                    Some(t) => {
                        p.image(t.id(), rect, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
                    }
                    None => {
                        p.rect_filled(rect, 10, Color32::from_rgb(25, 25, 30));
                    }
                }
                let sel = *path == cur;
                if sel {
                    p.rect_stroke(rect, 10, Stroke::new(3.0, accent), StrokeKind::Inside);
                } else if resp.hovered() {
                    p.rect_stroke(rect, 10, Stroke::new(2.0, Color32::WHITE), StrokeKind::Inside);
                }
                if resp.clicked() {
                    self.cfg.look.wallpaper = path.to_string_lossy().into();
                }
                if resp.secondary_clicked() {
                    delete = Some(path.clone());
                }
                resp.on_hover_text(path.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default());
            }
        });
        if let Some(p) = delete {
            if std::fs::remove_file(&p).is_ok() {
                self.thumbs.retain(|(q, _)| *q != p);
                if p == cur {
                    self.cfg.look.wallpaper = all;
                }
            }
        }
    }

    fn page_spacing(&mut self, ui: &mut egui::Ui, accent: Color32, accent2: Color32) {
        ui.vertical(|ui| {
            {
                section(ui, "spacing");
                row(ui, "gaps", |ui| {
                    ui.add(egui::Slider::new(&mut self.cfg.look.gaps, 0..=48).suffix(" px"));
                });
                row(ui, "border width", |ui| {
                    ui.add(egui::Slider::new(&mut self.cfg.look.border, 0..=10).suffix(" px"));
                });
                row(ui, "corner radius", |ui| {
                    ui.add(egui::Slider::new(&mut self.cfg.look.radius, 0..=32).suffix(" px"));
                });
                row(ui, "smart gaps", |ui| {
                    ui.checkbox(&mut self.cfg.look.smart_gaps, "");
                });
            }
            section(ui, "preview");
            // live mini preview
            let (rect, _) = ui.allocate_exact_size(Vec2::new(520.0, 300.0), Sense::hover());
            let p = ui.painter_at(rect);
            p.rect_filled(rect, 12, hex(&self.cfg.look.background));
            let k = 0.45;
            let g = self.cfg.look.gaps as f32 * k + 2.0;
            let b = self.cfg.look.border as f32 * k.max(0.5);
            let r = (self.cfg.look.radius as f32 * k) as u8;
            let a = rect.shrink(g);
            let mw = (a.width() - g) * 0.55;
            let h = (a.height() - g) / 2.0;
            let wins = [
                Rect::from_min_size(a.min, Vec2::new(mw, a.height())),
                Rect::from_min_size(Pos2::new(a.min.x + mw + g, a.min.y), Vec2::new(a.width() - mw - g, h)),
                Rect::from_min_size(Pos2::new(a.min.x + mw + g, a.min.y + h + g), Vec2::new(a.width() - mw - g, h)),
            ];
            for (i, w) in wins.iter().enumerate() {
                let c = if i == 0 { accent } else { hex(&self.cfg.look.inactive) };
                p.rect_filled(w.expand(b), r.saturating_add(b as u8), if i == 0 { accent2.lerp_to_gamma(c, 0.5) } else { c });
                p.rect_filled(*w, r, Color32::from_rgb(28, 28, 32));
            }
        });
    }

    fn page_effects(&mut self, ui: &mut egui::Ui) {
        let l = &mut self.cfg.look;
        section(ui, "shadows & glow");
        row(ui, "drop shadows", |ui| {
            ui.checkbox(&mut l.shadows, "");
        });
        row(ui, "shadow size", |ui| {
            ui.add(egui::Slider::new(&mut l.shadow_size, 0..=80).suffix(" px"));
        });
        row(ui, "shadow strength", |ui| {
            ui.add(egui::Slider::new(&mut l.shadow_opacity, 0.0..=1.0));
        });
        row(ui, "accent glow", |ui| {
            ui.checkbox(&mut l.glow, "focused window glows in your accent color");
        });
        section(ui, "unfocused windows");
        row(ui, "opacity", |ui| {
            ui.add(egui::Slider::new(&mut l.inactive_opacity, 0.3..=1.0));
        });
        row(ui, "dim", |ui| {
            ui.add(egui::Slider::new(&mut l.dim_inactive, 0.0..=0.6));
        });
        section(ui, "motion");
        row(ui, "animations", |ui| {
            ui.checkbox(&mut l.animations, "");
        });
        row(ui, "speed", |ui| {
            ui.add(egui::Slider::new(&mut l.anim_ms, 60..=500).suffix(" ms"));
        });
        let pick = |ui: &mut egui::Ui, label: &str, val: &mut String, opts: &[&str]| {
            row(ui, label, |ui| {
                for o in opts {
                    if ui.selectable_label(val == o, *o).clicked() {
                        *val = o.to_string();
                    }
                }
            });
        };
        pick(ui, "window open", &mut l.open_animation, &["pop", "fade", "slide", "none"]);
        pick(ui, "workspace switch", &mut l.workspace_animation, &["slide", "fade", "none"]);
        pick(ui, "curve", &mut l.curve, &["smooth", "spring", "linear"]);
    }

    fn page_apps(&mut self, ui: &mut egui::Ui) {
        let pick = |ui: &mut egui::Ui, label: &str, val: &mut String, found: &[String]| {
            section(ui, label);
            ui.horizontal_wrapped(|ui| {
                for f in found {
                    if ui.selectable_label(val == f, f.as_str()).clicked() {
                        *val = f.clone();
                    }
                }
                ui.label("or");
                ui.add(egui::TextEdit::singleline(val).desired_width(260.0));
            });
        };
        pick(ui, "terminal  (mod+Enter)", &mut self.cfg.general.terminal, &self.terminals);
        pick(ui, "launcher  (mod+d)", &mut self.cfg.general.launcher, &self.launchers);

        section(ui, "autostart");
        let mut remove = None;
        for (i, a) in self.cfg.general.autostart.iter_mut().enumerate() {
            ui.horizontal(|ui| {
                ui.add(egui::TextEdit::singleline(a).desired_width(420.0));
                if ui.button("remove").clicked() {
                    remove = Some(i);
                }
            });
        }
        if let Some(i) = remove {
            self.cfg.general.autostart.remove(i);
        }
        ui.horizontal(|ui| {
            ui.add(egui::TextEdit::singleline(&mut self.new_autostart).hint_text("e.g. waybar").desired_width(420.0));
            if ui.button("+ add").clicked() && !self.new_autostart.trim().is_empty() {
                self.cfg.general.autostart.push(std::mem::take(&mut self.new_autostart).trim().to_string());
            }
        });
        ui.horizontal_wrapped(|ui| {
            for s in ["waybar", "mako", "swaync", "nm-applet", "wl-paste --watch cliphist store"] {
                if which(s) && !self.cfg.general.autostart.iter().any(|a| a == s) && ui.small_button(format!("+ {s}")).clicked() {
                    self.cfg.general.autostart.push(s.into());
                }
            }
        });

        section(ui, "window rules — float these apps");
        let mut remove = None;
        for (i, r) in self.cfg.rules.iter().enumerate() {
            ui.horizontal(|ui| {
                let what = if !r.app_id.is_empty() { format!("app: {}", r.app_id) } else { format!("title: {}", r.title) };
                ui.label(RichText::new(what).monospace());
                let mut d = vec![];
                if r.float == Some(true) {
                    d.push("float".to_string());
                }
                if let Some(w) = r.workspace {
                    d.push(format!("workspace {w}"));
                }
                if let Some(o) = r.opacity {
                    d.push(format!("opacity {o}"));
                }
                ui.label(RichText::new(d.join(", ")).color(Color32::from_gray(130)));
                if ui.small_button("remove").clicked() {
                    remove = Some(i);
                }
            });
        }
        if let Some(i) = remove {
            self.cfg.rules.remove(i);
        }
        ui.horizontal(|ui| {
            ui.add(egui::TextEdit::singleline(&mut self.new_rule).hint_text("app id, e.g. pavucontrol").desired_width(260.0));
            if ui.button("+ float it").clicked() && !self.new_rule.trim().is_empty() {
                self.cfg.rules.push(Rule { app_id: std::mem::take(&mut self.new_rule).trim().into(), float: Some(true), ..Default::default() });
            }
        });
    }

    fn page_input(&mut self, ui: &mut egui::Ui) {
        let i = &mut self.cfg.input;
        section(ui, "keyboard");
        row(ui, "layout", |ui| {
            ui.add(egui::TextEdit::singleline(&mut i.kb_layout).desired_width(140.0));
            for l in ["us", "pl", "de", "fr", "gb", "ru", "us,ru"] {
                if ui.small_button(l).clicked() {
                    i.kb_layout = l.into();
                }
            }
        });
        row(ui, "variant", |ui| {
            ui.add(egui::TextEdit::singleline(&mut i.kb_variant).hint_text("optional").desired_width(140.0));
        });
        row(ui, "options", |ui| {
            ui.add(egui::TextEdit::singleline(&mut i.kb_options).hint_text("e.g. caps:escape").desired_width(220.0));
            if ui.small_button("caps as esc").clicked() {
                i.kb_options = "caps:escape".into();
            }
        });
        row(ui, "repeat delay", |ui| {
            ui.add(egui::Slider::new(&mut i.repeat_delay, 100..=800).suffix(" ms"));
        });
        row(ui, "repeat rate", |ui| {
            ui.add(egui::Slider::new(&mut i.repeat_rate, 5..=80).suffix(" /s"));
        });
        section(ui, "mouse & touchpad");
        row(ui, "focus follows mouse", |ui| {
            ui.checkbox(&mut self.cfg.general.focus_follows_mouse, "");
        });
        let i = &mut self.cfg.input;
        row(ui, "tap to click", |ui| {
            ui.checkbox(&mut i.tap_to_click, "");
        });
        row(ui, "natural scrolling", |ui| {
            ui.checkbox(&mut i.natural_scroll, "");
        });
        row(ui, "pointer speed", |ui| {
            ui.add(egui::Slider::new(&mut i.pointer_accel, -1.0..=1.0));
        });
        row(ui, "scroll speed", |ui| {
            ui.add(egui::Slider::new(&mut i.scroll_speed, 0.2..=4.0).suffix("×"));
        });
        row(ui, "cursor size", |ui| {
            ui.add(egui::Slider::new(&mut i.cursor_size, 16..=64).suffix(" px"));
        });
        row(ui, "swipe workspaces", |ui| {
            ui.checkbox(&mut i.swipe_workspaces, "");
            if i.swipe_workspaces {
                for n in [3u32, 4] {
                    ui.selectable_value(&mut i.swipe_fingers, n, format!("{n} fingers"));
                }
                ui.checkbox(&mut i.swipe_invert, "reverse");
            }
        });
    }

    fn page_binds(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label("Filter");
            ui.add(egui::TextEdit::singleline(&mut self.bind_filter).hint_text("key or action").desired_width(220.0));
            ui.label(RichText::new(format!("mod = {}", self.cfg.general.modkey)).color(Color32::from_gray(130)));
        });
        ui.add_space(6.0);
        let f = self.bind_filter.to_lowercase();
        let keys: Vec<String> = self
            .cfg
            .binds
            .iter()
            .filter(|(k, v)| f.is_empty() || k.to_lowercase().contains(&f) || v.to_lowercase().contains(&f))
            .map(|(k, _)| k.clone())
            .collect();
        let mut remove = None;
        egui::Grid::new("binds").striped(true).spacing([18.0, 6.0]).show(ui, |ui| {
            for k in keys {
                ui.label(RichText::new(&k).monospace().strong());
                if let Some(v) = self.cfg.binds.get_mut(&k) {
                    ui.add_sized([340.0, 24.0], egui::TextEdit::singleline(v));
                }
                if ui.small_button("remove").clicked() {
                    remove = Some(k.clone());
                }
                ui.end_row();
            }
        });
        if let Some(k) = remove {
            self.cfg.binds.remove(&k);
        }
        section(ui, "add a shortcut");
        ui.horizontal(|ui| {
            ui.add(egui::TextEdit::singleline(&mut self.new_bind.0).hint_text("mod+b").desired_width(160.0));
            ui.add(egui::TextEdit::singleline(&mut self.new_bind.1).hint_text("spawn firefox").desired_width(300.0));
            if ui.button("+ add").clicked() && !self.new_bind.0.trim().is_empty() && !self.new_bind.1.trim().is_empty() {
                let (k, v) = std::mem::take(&mut self.new_bind);
                self.cfg.binds.insert(k.trim().into(), v.trim().into());
            }
        });
        ui.label(
            RichText::new("actions: terminal · launcher · close · quit · reload · focus next|prev · swap next|prev · promote · ratio ±0.05 · layout tile|dwindle|grid|center|monocle|float|cycle · toggle-float · fullscreen · workspace N|next|prev · move-to-workspace N · wallpaper next · screenshot · spawn <cmd>")
                .small()
                .color(Color32::from_gray(120)),
        );
    }

    fn page_done(&mut self, ui: &mut egui::Ui, accent: Color32) {
        ui.horizontal(|ui| {
            ui.add(egui::Image::new(&self.icon).fit_to_exact_size(Vec2::splat(72.0)));
            ui.vertical(|ui| {
                ui.add_space(8.0);
                ui.label(RichText::new("You're all set.").size(22.0).strong());
                ui.label(RichText::new(format!("Saved to {}", config::config_path().display())).color(Color32::from_gray(140)));
            });
        });
        let m = if self.cfg.general.modkey == "alt" { "Alt" } else { "Super" };
        section(ui, "cheat sheet");
        egui::Grid::new("cheat").spacing([30.0, 6.0]).show(ui, |ui| {
            for (k, v) in [
                ("mod+Enter", "terminal"),
                ("mod+d", "launcher"),
                ("mod+q", "close window"),
                ("mod+j / k", "focus next / previous"),
                ("mod+shift+j / k", "move window"),
                ("mod+space", "make master"),
                ("mod+Tab", "cycle layouts"),
                ("mod+t g s c m", "tile · grid · dwindle · center · monocle"),
                ("mod+f", "fullscreen"),
                ("mod+1..9", "workspaces"),
                ("mod+Left / Right", "previous / next workspace"),
                ("mod+drag", "move / resize floating"),
                ("mod+ctrl+arrows", "move window to another monitor"),
                ("mod+w", "next wallpaper"),
                ("Print", "screenshot"),
                ("mod+shift+e", "quit crywm"),
            ] {
                ui.label(RichText::new(k.replace("mod", m)).monospace().strong().color(accent));
                ui.label(v);
                ui.end_row();
            }
        });
        ui.add_space(8.0);
        ui.label(RichText::new("Run `crywm --setup` (or this app) any time to come back.").color(Color32::from_gray(130)));
    }
}

fn main() -> eframe::Result {
    let icon = image::load_from_memory(ICON_SMALL).map(|i| i.to_rgba8()).ok().map(|i| egui::IconData {
        width: i.width(),
        height: i.height(),
        rgba: i.into_raw(),
    });
    let mut vp = egui::ViewportBuilder::default()
        .with_title(if std::env::args().any(|a| a == "--wizard") { "crywm setup" } else { "crywm settings" })
        .with_app_id("crywm-setup")
        .with_inner_size([1120.0, 760.0])
        .with_min_inner_size([900.0, 600.0]);
    if let Some(i) = icon {
        vp = vp.with_icon(i);
    }
    let opts = eframe::NativeOptions { viewport: vp, ..Default::default() };
    eframe::run_native("crywm-setup", opts, Box::new(|cc| Ok(Box::new(Setup::new(cc)))))
}
