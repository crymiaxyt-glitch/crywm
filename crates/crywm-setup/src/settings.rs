//! The Settings app: a home screen of categories (with search), each category
//! opening into tabs across the top. The 10-step wizard (`--wizard`) reuses
//! the same pages.

use eframe::egui::{self, Align2, Color32, FontId, Painter, Pos2, Rect, RichText, Sense, Stroke, StrokeKind, Vec2};

use crate::{card, config, row, section, Setup};

#[derive(Clone, Copy, PartialEq)]
pub enum Ico {
    Monitor,
    Palette,
    Panel,
    Tiles,
    Keyboard,
    Keycap,
    Apps,
    Bag,
}

pub struct Cat {
    pub id: &'static str,
    pub title: &'static str,
    pub desc: &'static str,
    pub icon: Ico,
    /// (tab id, title)
    pub tabs: &'static [(&'static str, &'static str)],
}

pub const CATS: &[Cat] = &[
    Cat {
        id: "system",
        title: "System",
        desc: "Display, notifications, power",
        icon: Ico::Monitor,
        tabs: &[("display", "Display"), ("night", "Night light"), ("notify", "Notifications"), ("osd", "Volume & brightness"), ("power", "Power menu"), ("about", "About")],
    },
    Cat {
        id: "personalization",
        title: "Personalization",
        desc: "Colors, wallpaper, effects, cursor",
        icon: Ico::Palette,
        tabs: &[("colors", "Colors"), ("wallpaper", "Wallpaper"), ("effects", "Effects"), ("cursor", "Cursor")],
    },
    Cat {
        id: "desktop",
        title: "Desktop",
        desc: "Bar, dock, launcher, cry apps",
        icon: Ico::Panel,
        tabs: &[("bar", "Bar"), ("dock", "Dock"), ("launcher", "Launcher"), ("components", "Components")],
    },
    Cat { id: "windows", title: "Windows", desc: "Layouts, gaps, borders", icon: Ico::Tiles, tabs: &[("layout", "Layout"), ("spacing", "Gaps & borders")] },
    Cat { id: "input", title: "Keyboard & mouse", desc: "Layout, repeat, touchpad, pointer", icon: Ico::Keyboard, tabs: &[("input", "Keyboard & mouse")] },
    Cat { id: "shortcuts", title: "Shortcuts", desc: "Modifier key and every keybind", icon: Ico::Keycap, tabs: &[("shortcuts", "Shortcuts")] },
    Cat { id: "apps", title: "Apps", desc: "Default apps, autostart, window rules", icon: Ico::Apps, tabs: &[("apps", "Apps"), ("defaults", "Default apps")] },
    Cat { id: "store", title: "Plugin store", desc: "Themes, wallpapers, presets", icon: Ico::Bag, tabs: &[("store", "Plugin store")] },
];

/// extra words people might search for, per tab
const KEYWORDS: &[(&str, &str)] = &[
    ("display", "monitor screen resolution refresh rate hz arrange position primary main hdmi displayport second multiple layout"),
    ("night", "night light blue light warm color temperature evening redshift gammastep"),
    ("defaults", "default apps open with browser file manager image viewer video music pdf mime"),
    ("notify", "notifications popup do not disturb dnd mako"),
    ("osd", "volume brightness sound audio media keys"),
    ("power", "shutdown restart reboot sleep suspend hibernate lock log out logout"),
    ("store", "plugin plugins store themes wallpapers presets download install submit community"),
    ("about", "version info config folder log ipc wizard reload help cheat sheet update updates github"),
    ("colors", "theme accent border gradient color dark"),
    ("wallpaper", "background image picture download"),
    ("effects", "shadow glow blur animation motion opacity dim transparency"),
    ("cursor", "mouse pointer theme size bibata"),
    ("bar", "panel top bar clock workspaces battery wifi network modules waybar"),
    ("dock", "taskbar pinned apps icons magnify autohide"),
    ("launcher", "run search apps calculator rofi menu"),
    ("components", "cry apps enable disable turn on off daemons"),
    ("layout", "tile dwindle grid monocle center master ratio focus follows mouse"),
    ("spacing", "gaps border width corner radius rounded smart gaps"),
    ("input", "keyboard layout language repeat touchpad tap natural scroll mouse speed acceleration"),
    ("shortcuts", "keybinds hotkeys modifier super alt keys bindings"),
    ("apps", "terminal default autostart startup rules float"),
];

pub fn find_tab(id: &str) -> Option<(usize, usize)> {
    CATS.iter().enumerate().find_map(|(c, cat)| cat.tabs.iter().position(|(t, _)| *t == id).map(|t| (c, t)))
}

#[derive(Default)]
pub struct Nav {
    /// None = home
    pub cat: Option<usize>,
    pub tab: usize,
    pub search: String,
}

impl Nav {
    pub fn tab_id(&self) -> &'static str {
        self.cat.map(|c| CATS[c].tabs[self.tab.min(CATS[c].tabs.len() - 1)].0).unwrap_or("")
    }
}

pub fn draw_icon(p: &Painter, r: Rect, ico: Ico, c: Color32) {
    let s = Stroke::new(1.8, c);
    let u = r.width() / 24.0;
    let at = |x: f32, y: f32| r.min + Vec2::new(x * u, y * u);
    let rr = |x: f32, y: f32, w: f32, h: f32| Rect::from_min_size(at(x, y), Vec2::new(w * u, h * u));
    match ico {
        Ico::Monitor => {
            p.rect_stroke(rr(2.0, 4.0, 20.0, 13.0), 2.0 * u, s, StrokeKind::Middle);
            p.line_segment([at(12.0, 17.0), at(12.0, 20.0)], s);
            p.line_segment([at(8.0, 20.5), at(16.0, 20.5)], s);
        }
        Ico::Palette => {
            p.circle_stroke(at(12.0, 12.0), 9.5 * u, s);
            for (x, y) in [(8.0, 9.0), (12.0, 7.0), (16.0, 9.0), (8.5, 14.0)] {
                p.circle_filled(at(x, y), 1.5 * u, c);
            }
            p.circle_stroke(at(14.5, 15.5), 2.0 * u, s);
        }
        Ico::Panel => {
            p.rect_stroke(rr(2.0, 3.0, 20.0, 18.0), 2.5 * u, s, StrokeKind::Middle);
            p.line_segment([at(2.0, 7.0), at(22.0, 7.0)], s);
            p.rect_stroke(rr(7.0, 16.0, 10.0, 2.8), 1.2 * u, s, StrokeKind::Middle);
        }
        Ico::Tiles => {
            p.rect_stroke(rr(2.5, 3.5, 9.0, 17.0), 1.8 * u, s, StrokeKind::Middle);
            p.rect_stroke(rr(13.5, 3.5, 8.0, 7.5), 1.8 * u, s, StrokeKind::Middle);
            p.rect_stroke(rr(13.5, 13.0, 8.0, 7.5), 1.8 * u, s, StrokeKind::Middle);
        }
        Ico::Keyboard => {
            p.rect_stroke(rr(1.5, 6.0, 21.0, 12.5), 2.0 * u, s, StrokeKind::Middle);
            for row in 0..2 {
                for k in 0..5 {
                    p.circle_filled(at(5.0 + k as f32 * 3.5, 9.5 + row as f32 * 3.0), 0.9 * u, c);
                }
            }
            p.line_segment([at(8.0, 15.5), at(16.0, 15.5)], s);
        }
        Ico::Keycap => {
            p.rect_stroke(rr(3.0, 3.0, 18.0, 18.0), 4.0 * u, s, StrokeKind::Middle);
            // ⌘-ish loop knot
            for (x, y) in [(9.0, 9.0), (15.0, 9.0), (9.0, 15.0), (15.0, 15.0)] {
                p.circle_stroke(at(x, y), 1.8 * u, s);
            }
            p.rect_stroke(rr(9.0, 9.0, 6.0, 6.0), 0.0, s, StrokeKind::Middle);
        }
        Ico::Apps => {
            for (x, y) in [(3.0, 3.0), (13.0, 3.0), (3.0, 13.0), (13.0, 13.0)] {
                p.rect_stroke(rr(x, y, 8.0, 8.0), 2.2 * u, s, StrokeKind::Middle);
            }
        }
        Ico::Bag => {
            p.rect_stroke(rr(3.5, 8.0, 17.0, 13.0), 2.5 * u, s, StrokeKind::Middle);
            // handle
            let pts: Vec<Pos2> = (0..=12)
                .map(|i| {
                    let a = std::f32::consts::PI * (1.0 + i as f32 / 12.0);
                    at(12.0 + 4.5 * a.cos(), 8.0 + 4.5 * a.sin())
                })
                .collect();
            p.add(egui::Shape::line(pts, s));
        }
    }
}

fn chevron_left(p: &Painter, c: Pos2, size: f32, col: Color32) {
    let s = Stroke::new(2.0, col);
    p.line_segment([c + Vec2::new(size * 0.25, -size * 0.5), c + Vec2::new(-size * 0.25, 0.0)], s);
    p.line_segment([c + Vec2::new(-size * 0.25, 0.0), c + Vec2::new(size * 0.25, size * 0.5)], s);
}

fn chevron_right(p: &Painter, c: Pos2, size: f32, col: Color32) {
    let s = Stroke::new(1.5, col);
    p.line_segment([c + Vec2::new(-size * 0.2, -size * 0.4), c + Vec2::new(size * 0.2, 0.0)], s);
    p.line_segment([c + Vec2::new(size * 0.2, 0.0), c + Vec2::new(-size * 0.2, size * 0.4)], s);
}

impl Setup {
    pub fn settings_ui(&mut self, ui: &mut egui::Ui, accent: Color32, accent2: Color32) {
        // the "keep display settings?" countdown runs on every page
        let ctx = ui.ctx().clone();
        self.keep_dialog(&ctx, accent);
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(Color32::from_rgb(12, 12, 14)).inner_margin(egui::Margin::symmetric(40, 28)))
            .show(ui, |ui| match self.nav.cat {
                None => self.home(ui, accent),
                Some(c) => self.category(ui, c, accent, accent2),
            });
    }

    fn home(&mut self, ui: &mut egui::Ui, accent: Color32) {
        ui.horizontal(|ui| {
            ui.add(egui::Image::new(&self.icon).fit_to_exact_size(Vec2::splat(44.0)));
            ui.add_space(6.0);
            ui.vertical(|ui| {
                ui.label(RichText::new("Settings").size(26.0).strong().color(Color32::WHITE));
                let user = std::env::var("USER").unwrap_or_default();
                ui.label(RichText::new(format!("crywm {}  ·  {user}", env!("CARGO_PKG_VERSION"))).color(Color32::from_gray(120)));
            });
        });
        ui.add_space(22.0);

        // search
        let w = ui.available_width().min(560.0);
        ui.vertical_centered(|ui| {
            let resp = ui.add(
                egui::TextEdit::singleline(&mut self.nav.search)
                    .hint_text("Find a setting")
                    .desired_width(w)
                    .font(FontId::proportional(16.0))
                    .margin(egui::Margin::symmetric(14, 10)),
            );
            if self.nav.search.is_empty() && !resp.has_focus() && ui.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Text(_)))) {
                resp.request_focus();
            }
        });
        ui.add_space(22.0);

        let q = self.nav.search.trim().to_lowercase();
        if !q.is_empty() {
            self.search_results(ui, &q, accent);
            return;
        }

        // category tiles
        let mut open = None;
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            let avail = ui.available_width();
            let cols = ((avail + 16.0) / (300.0 + 16.0)).floor().max(1.0) as usize;
            let tw = (avail - 16.0 * (cols as f32 - 1.0)) / cols as f32;
            egui::Grid::new("cats").spacing([16.0, 16.0]).show(ui, |ui| {
                for (i, c) in CATS.iter().enumerate() {
                    if card(ui, false, accent, Vec2::new(tw, 92.0), |p, r| {
                        let ib = Rect::from_center_size(r.left_center() + Vec2::new(24.0, 0.0), Vec2::splat(48.0));
                        p.rect_filled(ib, 12, accent.gamma_multiply(0.14));
                        draw_icon(p, Rect::from_center_size(ib.center(), Vec2::splat(26.0)), c.icon, accent);
                        p.text(r.left_center() + Vec2::new(66.0, -10.0), Align2::LEFT_CENTER, c.title, FontId::proportional(16.0), Color32::WHITE);
                        p.text(r.left_center() + Vec2::new(66.0, 12.0), Align2::LEFT_CENTER, c.desc, FontId::proportional(12.5), Color32::from_gray(140));
                    }) {
                        open = Some(i);
                    }
                    if (i + 1) % cols == 0 {
                        ui.end_row();
                    }
                }
            });
            ui.add_space(24.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new("New here?").color(Color32::from_gray(130)));
                if ui.link("Run the setup wizard").clicked() {
                    self.wizard = true;
                    self.step = 0;
                }
            });
        });
        if let Some(i) = open {
            self.nav.cat = Some(i);
            self.nav.tab = 0;
        }
    }

    fn search_results(&mut self, ui: &mut egui::Ui, q: &str, accent: Color32) {
        let words: Vec<&str> = q.split_whitespace().collect();
        let mut hits = vec![];
        for (ci, c) in CATS.iter().enumerate() {
            for (ti, (id, title)) in c.tabs.iter().enumerate() {
                let kw = KEYWORDS.iter().find(|(k, _)| k == id).map(|(_, w)| *w).unwrap_or("");
                let hay = format!("{} {} {} {kw}", title.to_lowercase(), c.title.to_lowercase(), c.desc.to_lowercase());
                if words.iter().all(|w| hay.contains(w)) {
                    let score = if title.to_lowercase().starts_with(words[0]) { 0 } else { 1 };
                    hits.push((score, ci, ti));
                }
            }
        }
        hits.sort();
        if hits.is_empty() {
            ui.vertical_centered(|ui| ui.label(RichText::new("Nothing matches that.").color(Color32::from_gray(130))));
            return;
        }
        let mut go = None;
        ui.vertical_centered(|ui| {
            let w = ui.available_width().min(560.0);
            for (_, ci, ti) in hits {
                let c = &CATS[ci];
                if card(ui, false, accent, Vec2::new(w, 56.0), |p, r| {
                    draw_icon(p, Rect::from_center_size(r.left_center() + Vec2::new(12.0, 0.0), Vec2::splat(22.0)), c.icon, accent);
                    p.text(r.left_center() + Vec2::new(40.0, -8.0), Align2::LEFT_CENTER, c.tabs[ti].1, FontId::proportional(15.0), Color32::WHITE);
                    p.text(r.left_center() + Vec2::new(40.0, 10.0), Align2::LEFT_CENTER, c.title, FontId::proportional(12.0), Color32::from_gray(130));
                }) {
                    go = Some((ci, ti));
                }
                ui.add_space(6.0);
            }
        });
        if let Some((c, t)) = go {
            self.nav.cat = Some(c);
            self.nav.tab = t;
            self.nav.search.clear();
        }
    }

    fn category(&mut self, ui: &mut egui::Ui, ci: usize, accent: Color32, accent2: Color32) {
        let cat = &CATS[ci];
        let tab = self.nav.tab.min(cat.tabs.len() - 1);
        // back + breadcrumb
        ui.horizontal(|ui| {
            let (r, resp) = ui.allocate_exact_size(Vec2::splat(34.0), Sense::click());
            let p = ui.painter();
            p.rect_filled(r, 10, if resp.hovered() { Color32::from_rgb(34, 34, 40) } else { Color32::from_rgb(24, 24, 28) });
            chevron_left(p, r.center(), 12.0, Color32::from_gray(220));
            if resp.on_hover_text("back to all settings").clicked() || ui.input(|i| i.pointer.button_clicked(egui::PointerButton::Extra1)) {
                self.nav.cat = None;
            }
            ui.add_space(8.0);
            if ui.add(egui::Label::new(RichText::new("Settings").size(14.0).color(Color32::from_gray(130))).sense(Sense::click())).clicked() {
                self.nav.cat = None;
            }
            let (cr, _) = ui.allocate_exact_size(Vec2::new(14.0, 20.0), Sense::hover());
            chevron_right(ui.painter(), cr.center(), 10.0, Color32::from_gray(100));
            ui.label(RichText::new(cat.title).size(14.0).color(Color32::from_gray(200)));
        });
        ui.add_space(14.0);
        ui.horizontal(|ui| {
            let (ir, _) = ui.allocate_exact_size(Vec2::splat(30.0), Sense::hover());
            draw_icon(ui.painter(), ir, cat.icon, accent);
            ui.add_space(4.0);
            let title = if cat.tabs.len() == 1 { cat.title } else { cat.tabs[tab].1 };
            ui.label(RichText::new(title).size(28.0).strong().color(Color32::WHITE));
        });

        // tabs across the top
        if cat.tabs.len() > 1 {
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                for (i, (_, name)) in cat.tabs.iter().enumerate() {
                    let sel = i == tab;
                    let text = RichText::new(*name).size(14.0).color(if sel { accent } else { Color32::from_gray(170) });
                    let b = egui::Button::new(text)
                        .fill(if sel { accent.gamma_multiply(0.16) } else { Color32::TRANSPARENT })
                        .stroke(if sel { Stroke::new(1.0, accent.gamma_multiply(0.6)) } else { Stroke::NONE })
                        .corner_radius(18)
                        .min_size(Vec2::new(0.0, 34.0));
                    if ui.add(b).clicked() {
                        self.nav.tab = i;
                    }
                }
            });
        }
        ui.add_space(8.0);
        let (sep, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover());
        ui.painter().rect_filled(sep, 0, Color32::from_rgb(32, 32, 38));
        ui.add_space(10.0);

        let id = cat.tabs[tab].0;
        egui::ScrollArea::vertical().id_salt(("tab", id)).auto_shrink([false, false]).show(ui, |ui| {
            ui.set_max_width(980.0);
            self.tab_ui(ui, id, accent, accent2);
            ui.add_space(30.0);
        });
    }

    pub fn tab_ui(&mut self, ui: &mut egui::Ui, id: &str, accent: Color32, accent2: Color32) {
        match id {
            "display" => self.page_display(ui, accent),
            "night" => self.page_night(ui, accent),
            "defaults" => self.page_defaults(ui, accent),
            "notify" => self.page_notify(ui, accent),
            "osd" => self.page_osd(ui, accent),
            "power" => self.page_power(ui, accent),
            "about" => self.page_about(ui, accent),
            "store" => {
                ui.label(RichText::new("The plugin store is its own app now: sniffle.").color(Color32::from_gray(170)));
                ui.add_space(8.0);
                if ui.button(RichText::new("Open sniffle").strong()).clicked() {
                    let _ = std::process::Command::new(crate::desk::cry_bin("sniffle")).spawn();
                }
                let _ = accent;
            }
            "colors" => self.page_colors(ui, accent, accent2),
            "wallpaper" => self.page_wallpaper(ui, accent),
            "effects" => self.page_effects(ui),
            "cursor" => self.page_cursor(ui, accent),
            "bar" => self.page_bar(ui, accent),
            "dock" => self.page_dock(ui, accent),
            "launcher" => self.page_launcher(ui, accent),
            "components" => {
                self.desktop_presets(ui, accent);
                ui.add_space(14.0);
                self.page_components(ui, accent)
            }
            "layout" => self.page_layout(ui, accent),
            "spacing" => self.page_spacing(ui, accent, accent2),
            "input" => self.page_input(ui),
            "shortcuts" => {
                self.modkey_picker(ui, accent);
                ui.add_space(10.0);
                self.page_binds(ui);
            }
            _ => self.page_apps(ui),
        }
    }

    pub fn modkey_picker(&mut self, ui: &mut egui::Ui, accent: Color32) {
        section(ui, "modifier key — every shortcut starts with it");
        ui.horizontal(|ui| {
            for (id, name, desc) in [("super", "Super", "the Windows key, recommended"), ("alt", "Alt", "handy when nesting crywm in another desktop")] {
                let sel = self.cfg.general.modkey == id;
                if card(ui, sel, accent, Vec2::new(260.0, 84.0), |p, r| {
                    p.text(r.left_top(), Align2::LEFT_TOP, name, FontId::proportional(22.0), Color32::WHITE);
                    p.text(r.left_bottom(), Align2::LEFT_BOTTOM, desc, FontId::proportional(12.5), Color32::from_gray(150));
                }) {
                    self.cfg.general.modkey = id.into();
                }
            }
        });
    }

    fn page_about(&mut self, ui: &mut egui::Ui, accent: Color32) {
        ui.horizontal(|ui| {
            ui.add(egui::Image::new(&self.icon).fit_to_exact_size(Vec2::splat(72.0)));
            ui.vertical(|ui| {
                ui.add_space(10.0);
                ui.label(RichText::new("crywm").size(24.0).strong().color(Color32::WHITE));
                ui.label(RichText::new(format!("version {}  ·  a tiling Wayland compositor in Rust", env!("CARGO_PKG_VERSION"))).color(Color32::from_gray(140)));
            });
        });
        section(ui, "files");
        let home = std::env::var("HOME").unwrap_or_default();
        let short = |p: &std::path::Path| p.to_string_lossy().replacen(&home, "~", 1);
        let cfgp = config::config_path();
        let dir = cfgp.parent().map(|p| p.to_path_buf()).unwrap_or_default();
        egui::Grid::new("files").spacing([24.0, 6.0]).show(ui, |ui| {
            for (k, v) in [
                ("config", short(&cfgp)),
                ("app configs", short(&dir)),
                ("wallpapers", short(&crate::wallpaper::wall_dir())),
                ("log", format!("{home}/.local/state/crywm/crywm.log").replacen(&home, "~", 1)),
                ("IPC socket", short(&cry_common::ipc::socket_path())),
            ] {
                ui.label(RichText::new(k).color(Color32::from_gray(140)));
                ui.label(RichText::new(v).monospace());
                ui.end_row();
            }
        });
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            if ui.button("Open config folder").clicked() {
                let _ = std::process::Command::new("xdg-open").arg(&dir).spawn();
            }
            if ui.button("Reload crywm config").clicked() {
                cry_common::ipc::Client::action("reload");
            }
            if ui.button("Run the setup wizard").clicked() {
                self.wizard = true;
                self.step = 0;
            }
        });
        section(ui, "updates");
        row(ui, "check github", |ui| {
            ui.checkbox(&mut self.cfg.updates.check, "");
            ui.label(RichText::new("a notification tells you how many updates you're behind").weak());
        });
        ui.horizontal(|ui| {
            let crywm = crate::desk::cry_bin("crywm");
            let msg = self.update_msg.clone();
            if ui.button("Check now").clicked() {
                *msg.lock().unwrap() = Some("checking…".into());
                let ctx = ui.ctx().clone();
                let crywm = crywm.clone();
                let msg = msg.clone();
                std::thread::spawn(move || {
                    let out = std::process::Command::new(&crywm).arg("--update-check").output();
                    let text = match out {
                        Ok(o) => String::from_utf8_lossy(&o.stdout).trim().to_string(),
                        Err(e) => format!("can't run crywm: {e}"),
                    };
                    *msg.lock().unwrap() = Some(text);
                    ctx.request_repaint();
                });
            }
            if ui.button("Update now").clicked() {
                let t = &self.cfg.general.terminal;
                let _ = std::process::Command::new("sh").arg("-c").arg(format!("{t} -e '{crywm}' --update")).spawn();
            }
            let shown = msg.lock().unwrap().clone();
            if let Some(m) = shown {
                ui.label(RichText::new(m).color(accent));
            }
        });
        let m = if self.cfg.general.modkey == "alt" { "Alt" } else { "Super" };
        section(ui, "cheat sheet");
        egui::Grid::new("cheat").spacing([30.0, 6.0]).show(ui, |ui| {
            for (k, v) in [
                ("mod+Enter", "terminal"),
                ("mod+d", "launcher"),
                ("mod+q", "close window"),
                ("mod+j / k", "focus next / previous"),
                ("mod+Tab", "cycle layouts"),
                ("mod+f", "fullscreen"),
                ("mod+1..9", "workspaces (each monitor has its own)"),
                ("mod+drag", "move / resize floating (works across monitors)"),
                ("mod+ctrl+arrows", "move window to the next monitor"),
                ("mod+Escape", "power menu"),
                ("Print", "screenshot"),
            ] {
                ui.label(RichText::new(k.replace("mod", m)).monospace().strong().color(accent));
                ui.label(v);
                ui.end_row();
            }
        });
    }
}
