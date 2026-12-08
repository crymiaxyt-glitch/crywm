//! "Desktop" pages: turn cry-* apps on/off, configure each one, pick a cursor.

use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
};

use cry_common::{
    apps::{AppConfig, BarConfig, DockConfig, LauncherConfig, NotifyConfig, OsdConfig, PowerConfig, BAR_MODULES, COMPONENTS},
    cursors,
};
use eframe::egui::{self, Color32, ColorImage, RichText, Sense, Stroke, StrokeKind, TextureHandle, TextureOptions, Vec2};

use crate::{row, section, Setup};

/// (id, title, subtitle) — shown under "Desktop" in the sidebar
pub const PAGES: &[(&str, &str, &str)] = &[
    ("components", "Components", "turn apps on and off"),
    ("bar", "Bar", "top panel"),
    ("dock", "Dock", "your apps"),
    ("notify", "Notifications", "pop-ups"),
    ("osd", "OSD", "volume & brightness"),
    ("launcher", "Launcher", "mod+d"),
    ("power", "Power menu", "mod+shift+e"),
    ("cursor", "Cursor", "themes & size"),
];

/// One app config + what's on disk, for autosave.
pub struct Tracked<T: AppConfig> {
    pub cfg: T,
    written: String,
}

impl<T: AppConfig> Tracked<T> {
    fn load() -> Self {
        let cfg = T::load();
        let written = if T::exists() { toml::to_string(&cfg).unwrap_or_default() } else { String::new() };
        Tracked { cfg, written }
    }
    /// Save if changed (or if the file doesn't exist yet and `create`).
    fn sync(&mut self, create: bool) {
        let now = toml::to_string(&self.cfg).unwrap_or_default();
        if now != self.written && (create || T::exists() || !self.written.is_empty()) && self.cfg.save().is_ok() {
            self.written = now;
        }
    }
}

#[derive(Default)]
pub struct CursorDl {
    pub busy: Option<String>,
    pub msg: String,
    pub finished: bool,
}

pub struct Desk {
    pub bar: Tracked<BarConfig>,
    pub dock: Tracked<DockConfig>,
    pub notify: Tracked<NotifyConfig>,
    pub osd: Tracked<OsdConfig>,
    pub launcher: Tracked<LauncherConfig>,
    pub power: Tracked<PowerConfig>,
    pub add_module: [String; 3],
    pub new_pin: String,
    pub apps: Vec<(String, String)>,
    /// installed themes with preview textures
    pub cursors: Vec<(String, PathBuf, Vec<TextureHandle>)>,
    pub cursor_dl: Arc<Mutex<CursorDl>>,
    pub cursors_loaded: bool,
}

impl Desk {
    pub fn new() -> Desk {
        Desk {
            bar: Tracked::load(),
            dock: Tracked::load(),
            notify: Tracked::load(),
            osd: Tracked::load(),
            launcher: Tracked::load(),
            power: Tracked::load(),
            add_module: Default::default(),
            new_pin: String::new(),
            apps: desktop_apps(),
            cursors: vec![],
            cursor_dl: Arc::new(Mutex::new(CursorDl::default())),
            cursors_loaded: false,
        }
    }

    /// Visiting a page counts as configuring it, so its file gets written.
    pub fn sync(&mut self, page: &str) {
        self.bar.sync(page == "bar");
        self.dock.sync(page == "dock");
        self.notify.sync(page == "notify");
        self.osd.sync(page == "osd");
        self.launcher.sync(page == "launcher");
        self.power.sync(page == "power");
    }
}

/// (desktop id, name) of installed apps, for the dock pin picker.
fn desktop_apps() -> Vec<(String, String)> {
    let mut out = vec![];
    let mut dirs = vec![cry_common::data_dir().join("applications")];
    for d in std::env::var("XDG_DATA_DIRS").unwrap_or_else(|_| "/usr/local/share:/usr/share".into()).split(':') {
        dirs.push(PathBuf::from(d).join("applications"));
    }
    for d in dirs {
        let Ok(rd) = std::fs::read_dir(d) else { continue };
        for e in rd.flatten() {
            let p = e.path();
            if p.extension().and_then(|x| x.to_str()) != Some("desktop") {
                continue;
            }
            let text = std::fs::read_to_string(&p).unwrap_or_default();
            if text.contains("NoDisplay=true") {
                continue;
            }
            let name = text.lines().find_map(|l| l.strip_prefix("Name=")).unwrap_or("").to_string();
            let id = p.file_stem().unwrap_or_default().to_string_lossy().into_owned();
            if !name.is_empty() && !out.iter().any(|(i, _): &(String, String)| *i == id) {
                out.push((id, name));
            }
        }
    }
    out.sort_by_key(|(_, n)| n.to_lowercase());
    out
}

/// A cry-* binary next to us (target dir / install dir), else PATH.
pub fn cry_bin(name: &str) -> String {
    std::env::current_exe()
        .ok()
        .map(|p| p.with_file_name(name))
        .filter(|p| p.is_file())
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|| name.into())
}

fn spawn(cmd: &str) {
    let _ = std::process::Command::new("/bin/sh").arg("-c").arg(format!("{cmd} >/dev/null 2>&1 &")).spawn().map(|mut c| {
        std::thread::spawn(move || {
            let _ = c.wait();
        })
    });
}

fn pick(ui: &mut egui::Ui, val: &mut String, opts: &[&str]) {
    for o in opts {
        if ui.selectable_label(val == o, *o).clicked() {
            *val = o.to_string();
        }
    }
}

fn try_button(ui: &mut egui::Ui, label: &str, cmd: String) {
    if ui.button(label).clicked() {
        spawn(&cmd);
    }
}

impl Setup {
    pub fn page_components(&mut self, ui: &mut egui::Ui, accent: Color32) {
        ui.label(RichText::new("crywm runs these for you. Switching one off stops it right away; switching it on starts it.").color(Color32::from_gray(150)));
        ui.add_space(8.0);
        let mut goto = None;
        ui.horizontal_wrapped(|ui| {
            for (name, title, desc) in COMPONENTS {
                let on = self.cfg.components.get(name);
                let configured = cry_common::apps::configured(name);
                let installed = std::path::Path::new(&cry_bin(&format!("cry-{name}"))).is_file() || cry_common::which(&format!("cry-{name}"));
                let (rect, resp) = ui.allocate_exact_size(Vec2::new(300.0, 108.0), Sense::click());
                let p = ui.painter_at(rect);
                p.rect_filled(rect, 14, if resp.hovered() { Color32::from_rgb(28, 28, 34) } else { Color32::from_rgb(22, 22, 26) });
                p.rect_stroke(rect, 14, if on { Stroke::new(1.5, accent) } else { Stroke::new(1.0, Color32::from_rgb(45, 45, 52)) }, StrokeKind::Inside);
                let r = rect.shrink(16.0);
                p.text(r.left_top(), egui::Align2::LEFT_TOP, format!("cry-{name}"), egui::FontId::proportional(16.0), Color32::WHITE);
                p.text(r.left_top() + Vec2::new(0.0, 22.0), egui::Align2::LEFT_TOP, *title, egui::FontId::proportional(12.5), accent);
                p.text(r.left_top() + Vec2::new(0.0, 40.0), egui::Align2::LEFT_TOP, *desc, egui::FontId::proportional(12.5), Color32::from_gray(150));
                let status = if !installed {
                    ("not built", Color32::from_rgb(255, 120, 120))
                } else if !configured {
                    ("defaults", Color32::from_gray(130))
                } else {
                    ("configured", Color32::from_gray(130))
                };
                p.text(r.left_bottom(), egui::Align2::LEFT_BOTTOM, status.0, egui::FontId::proportional(11.5), status.1);
                // switch
                let sw = egui::Rect::from_min_size(egui::pos2(r.max.x - 40.0, r.min.y), Vec2::new(40.0, 22.0));
                let t = ui.ctx().animate_bool_with_time(ui.scope_id().with(("sw", name)), on, 0.15);
                p.rect_filled(sw, 11, Color32::from_gray(60).lerp_to_gamma(accent, t));
                p.circle_filled(egui::pos2(sw.min.x + 11.0 + t * 18.0, sw.center().y), 8.0, Color32::WHITE);
                if resp.clicked() {
                    let hit_switch = resp.interact_pointer_pos().is_some_and(|q| sw.expand(8.0).contains(q));
                    if hit_switch || name == &"hint" {
                        if let Some(v) = self.cfg.components.get_mut(name) {
                            *v = !*v;
                        }
                    } else {
                        goto = Some(*name);
                    }
                }
            }
        });
        ui.add_space(10.0);
        ui.label(RichText::new("Click a card to configure it, click the switch to turn it on or off.").small().color(Color32::from_gray(110)));
        if let Some(n) = goto {
            self.goto_page(n);
        }
    }

    pub fn page_bar(&mut self, ui: &mut egui::Ui, accent: Color32) {
        let c = &mut self.desk.bar.cfg;
        section(ui, "placement");
        row(ui, "position", |ui| pick(ui, &mut c.position, &["top", "bottom"]));
        row(ui, "floating", |ui| {
            ui.checkbox(&mut c.floating, "detached, rounded, with a gap");
        });
        row(ui, "height", |ui| {
            ui.add(egui::Slider::new(&mut c.height, 24..=56).suffix(" px"));
        });
        row(ui, "margin", |ui| {
            ui.add(egui::Slider::new(&mut c.margin, 0..=30).suffix(" px"));
        });
        row(ui, "corner radius", |ui| {
            ui.add(egui::Slider::new(&mut c.radius, 0.0..=28.0));
        });
        row(ui, "opacity", |ui| {
            ui.add(egui::Slider::new(&mut c.opacity, 0.2..=1.0));
        });
        row(ui, "text size", |ui| {
            ui.add(egui::Slider::new(&mut c.font_size, 10.0..=20.0));
        });
        section(ui, "modules — click one to remove it, < > to move it");
        let cols = ["left", "center", "right"];
        ui.columns(3, |colui| {
            for (k, col) in colui.iter_mut().enumerate() {
                col.label(RichText::new(cols[k]).strong().color(accent));
                let list = match k {
                    0 => &mut c.left,
                    1 => &mut c.center,
                    _ => &mut c.right,
                };
                let mut remove = None;
                let mut mv: Option<(usize, i32)> = None;
                for (i, m) in list.iter().enumerate() {
                    col.horizontal(|ui| {
                        if ui.small_button("<").clicked() {
                            mv = Some((i, -1));
                        }
                        if ui.button(m.as_str()).on_hover_text("remove").clicked() {
                            remove = Some(i);
                        }
                        if ui.small_button(">").clicked() {
                            mv = Some((i, 1));
                        }
                    });
                }
                if let Some(i) = remove {
                    list.remove(i);
                }
                if let Some((i, d)) = mv {
                    let j = i as i32 + d;
                    if j >= 0 && (j as usize) < list.len() {
                        list.swap(i, j as usize);
                    }
                }
                let add = &mut self.desk.add_module[k];
                egui::ComboBox::from_id_salt(("addmod", k)).selected_text(if add.is_empty() { "+ add module" } else { add.as_str() }).show_ui(col, |ui| {
                    for (m, d) in BAR_MODULES {
                        if ui.selectable_label(false, format!("{m}  ·  {d}")).clicked() {
                            *add = m.to_string();
                        }
                    }
                });
                if !add.is_empty() {
                    let m = std::mem::take(add);
                    let list = match k {
                        0 => &mut c.left,
                        1 => &mut c.center,
                        _ => &mut c.right,
                    };
                    list.push(m);
                }
            }
        });
        section(ui, "details");
        row(ui, "clock format", |ui| {
            ui.add(egui::TextEdit::singleline(&mut c.clock_format).desired_width(120.0));
            for f in ["%H:%M", "%H:%M:%S", "%I:%M %p", "%a %H:%M", "%d %b  %H:%M"] {
                if ui.small_button(f).clicked() {
                    c.clock_format = f.into();
                }
            }
        });
        row(ui, "date format", |ui| {
            ui.add(egui::TextEdit::singleline(&mut c.date_format).desired_width(120.0));
        });
        row(ui, "workspaces", |ui| pick(ui, &mut c.workspace_style, &["dots", "numbers", "roman"]));
        row(ui, "show empty workspaces", |ui| {
            ui.checkbox(&mut c.show_empty_workspaces, "all 9, not just used ones");
        });
        row(ui, "accent line", |ui| {
            ui.checkbox(&mut c.accent_line, "gradient line along the bar");
        });
        row(ui, "icons", |ui| {
            ui.checkbox(&mut c.icons, "icons next to values");
        });
    }

    pub fn page_dock(&mut self, ui: &mut egui::Ui, _accent: Color32) {
        let c = &mut self.desk.dock.cfg;
        section(ui, "look");
        row(ui, "icon size", |ui| {
            ui.add(egui::Slider::new(&mut c.icon_size, 24..=96).suffix(" px"));
        });
        row(ui, "magnification", |ui| {
            ui.add(egui::Slider::new(&mut c.magnify, 1.0..=2.5).suffix("×"));
        });
        row(ui, "opacity", |ui| {
            ui.add(egui::Slider::new(&mut c.opacity, 0.2..=1.0));
        });
        row(ui, "corner radius", |ui| {
            ui.add(egui::Slider::new(&mut c.radius, 0.0..=32.0));
        });
        row(ui, "margin", |ui| {
            ui.add(egui::Slider::new(&mut c.margin, 0..=40).suffix(" px"));
        });
        section(ui, "behaviour");
        row(ui, "auto-hide", |ui| {
            ui.checkbox(&mut c.autohide, "hide until the mouse touches the bottom edge (shown on empty workspaces)");
        });
        row(ui, "running apps", |ui| {
            ui.checkbox(&mut c.show_running, "show apps that aren't pinned too");
        });
        row(ui, "reserve space", |ui| {
            ui.checkbox(&mut c.reserve_space, "windows don't go under the dock (when not auto-hiding)");
        });
        section(ui, "pinned — right-click an icon in the dock to pin / unpin");
        let mut remove = None;
        let mut mv: Option<(usize, i32)> = None;
        for (i, p) in c.pinned.iter().enumerate() {
            ui.horizontal(|ui| {
                if ui.small_button("up").clicked() {
                    mv = Some((i, -1));
                }
                if ui.small_button("down").clicked() {
                    mv = Some((i, 1));
                }
                ui.label(RichText::new(p).monospace());
                if ui.small_button("remove").clicked() {
                    remove = Some(i);
                }
            });
        }
        if let Some(i) = remove {
            c.pinned.remove(i);
        }
        if let Some((i, d)) = mv {
            let j = i as i32 + d;
            if j >= 0 && (j as usize) < c.pinned.len() {
                c.pinned.swap(i, j as usize);
            }
        }
        let apps = &self.desk.apps;
        let new_pin = &mut self.desk.new_pin;
        egui::ComboBox::from_id_salt("pin").selected_text("+ pin an app").width(260.0).show_ui(ui, |ui| {
            for (id, name) in apps {
                if ui.selectable_label(false, name).clicked() {
                    *new_pin = id.clone();
                }
            }
        });
        if !new_pin.is_empty() {
            let p = std::mem::take(new_pin);
            if !c.pinned.contains(&p) {
                c.pinned.push(p);
            }
        }
    }

    pub fn page_notify(&mut self, ui: &mut egui::Ui, _accent: Color32) {
        let c = &mut self.desk.notify.cfg;
        section(ui, "where");
        row(ui, "position", |ui| pick(ui, &mut c.position, &["top-right", "top-center", "top-left", "bottom-right", "bottom-center", "bottom-left"]));
        row(ui, "width", |ui| {
            ui.add(egui::Slider::new(&mut c.width, 260..=560).suffix(" px"));
        });
        section(ui, "behaviour");
        row(ui, "stay for", |ui| {
            ui.add(egui::Slider::new(&mut c.timeout_ms, 1000..=20000).suffix(" ms"));
        });
        row(ui, "at most", |ui| {
            ui.add(egui::Slider::new(&mut c.max_visible, 1..=10).suffix(" at once"));
        });
        row(ui, "do not disturb", |ui| {
            ui.checkbox(&mut c.dnd, "only critical ones pop up (also: bell in the bar)");
        });
        row(ui, "critical", |ui| {
            ui.checkbox(&mut c.critical_sticky, "stay until clicked");
        });
        row(ui, "icons", |ui| {
            ui.checkbox(&mut c.show_icons, "");
        });
        section(ui, "look");
        row(ui, "corner radius", |ui| {
            ui.add(egui::Slider::new(&mut c.radius, 0.0..=28.0));
        });
        row(ui, "opacity", |ui| {
            ui.add(egui::Slider::new(&mut c.opacity, 0.3..=1.0));
        });
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            let b = cry_bin("cry-notify");
            try_button(ui, "Send a test notification", format!("{b} send -a crywm 'Hello from crywm' 'This is what notifications look like.'"));
            try_button(ui, "with buttons", format!("{b} send -a crywm -A ok=Nice -A no=Meh 'Do you like it?' 'Actions show up as buttons.'"));
            try_button(ui, "critical", format!("{b} send -a crywm -u critical 'Battery low' 'Critical notifications get a red edge.'"));
        });
    }

    pub fn page_osd(&mut self, ui: &mut egui::Ui, _accent: Color32) {
        let c = &mut self.desk.osd.cfg;
        row(ui, "position", |ui| pick(ui, &mut c.position, &["bottom", "center", "top"]));
        row(ui, "width", |ui| {
            ui.add(egui::Slider::new(&mut c.width, 200..=520).suffix(" px"));
        });
        row(ui, "visible for", |ui| {
            ui.add(egui::Slider::new(&mut c.timeout_ms, 500..=4000).suffix(" ms"));
        });
        row(ui, "step", |ui| {
            ui.add(egui::Slider::new(&mut c.step, 1..=20).suffix(" %"));
        });
        row(ui, "over 100%", |ui| {
            ui.checkbox(&mut c.overamplify, "allow volume up to 150%");
        });
        ui.add_space(8.0);
        ui.label(RichText::new("Media keys (XF86Audio*, XF86MonBrightness*) are bound by default; see Keybinds.").small().color(Color32::from_gray(120)));
        ui.horizontal(|ui| {
            let b = cry_bin("cry-osd");
            try_button(ui, "Volume +", format!("{b} volume +5"));
            try_button(ui, "Volume -", format!("{b} volume -5"));
            try_button(ui, "Mute", format!("{b} volume mute"));
        });
    }

    pub fn page_launcher(&mut self, ui: &mut egui::Ui, _accent: Color32) {
        let c = &mut self.desk.launcher.cfg;
        row(ui, "width", |ui| {
            ui.add(egui::Slider::new(&mut c.width, 400..=1000).suffix(" px"));
        });
        row(ui, "results", |ui| {
            ui.add(egui::Slider::new(&mut c.max_results, 3..=14));
        });
        row(ui, "text size", |ui| {
            ui.add(egui::Slider::new(&mut c.font_size, 12.0..=24.0));
        });
        row(ui, "icons", |ui| {
            ui.checkbox(&mut c.show_icons, "");
        });
        row(ui, "calculator", |ui| {
            ui.checkbox(&mut c.calculator, "type =2^10 or 3*(4+5)");
        });
        row(ui, "commands", |ui| {
            ui.checkbox(&mut c.run_commands, ">cmd runs it, >>cmd in a terminal");
        });
        row(ui, "learn", |ui| {
            ui.checkbox(&mut c.remember_usage, "apps you use most come first");
        });
        row(ui, "dim screen", |ui| {
            ui.checkbox(&mut c.dim_background, "");
        });
        ui.add_space(6.0);
        if !self.cfg.components.launcher {
            ui.label(RichText::new(format!("cry-launcher is switched off; mod+d runs `{}`.", self.cfg.general.launcher)).color(Color32::from_rgb(255, 170, 120)));
        }
        try_button(ui, "Open the launcher", cry_bin("cry-launcher"));
    }

    pub fn page_power(&mut self, ui: &mut egui::Ui, _accent: Color32) {
        row(ui, "lock after", |ui| {
            let m = &mut self.cfg.general.lock_after_minutes;
            let mut on = *m > 0;
            if ui.checkbox(&mut on, "").changed() {
                *m = if on { 10 } else { 0 };
            }
            if *m > 0 {
                ui.add(egui::Slider::new(m, 1..=120).suffix(" min idle"));
            } else {
                ui.label(egui::RichText::new("never (mod+shift+L locks any time)").weak());
            }
        });
        row(ui, "screen off after", |ui| {
            let m = &mut self.cfg.general.screen_off_minutes;
            let mut on = *m > 0;
            if ui.checkbox(&mut on, "").changed() {
                *m = if on { 10 } else { 0 };
            }
            if *m > 0 {
                ui.add(egui::Slider::new(m, 1..=120).suffix(" min idle"));
            } else {
                ui.label(egui::RichText::new("never").weak());
            }
        });
        let c = &mut self.desk.power.cfg;
        row(ui, "lock command", |ui| {
            ui.add(egui::TextEdit::singleline(&mut c.lock_cmd).hint_text("empty = no lock button").desired_width(220.0));
            for l in ["cry-lock", "swaylock -f", "gtklock", "hyprlock"] {
                if cry_common::which(l.split_whitespace().next().unwrap_or("")) && ui.small_button(l).clicked() {
                    c.lock_cmd = l.into();
                }
            }
        });
        row(ui, "sleep", |ui| {
            ui.checkbox(&mut c.show_suspend, "");
        });
        row(ui, "hibernate", |ui| {
            ui.checkbox(&mut c.show_hibernate, "");
        });
        row(ui, "confirm", |ui| {
            ui.checkbox(&mut c.confirm, "click twice for log out / restart / shut down");
        });
        ui.add_space(6.0);
        try_button(ui, "Open the power menu", cry_bin("cry-power"));
    }

    pub fn page_cursor(&mut self, ui: &mut egui::Ui, accent: Color32) {
        if !self.desk.cursors_loaded || std::mem::take(&mut self.desk.cursor_dl.lock().unwrap().finished) {
            self.desk.cursors_loaded = true;
            self.desk.cursors = cursors::installed()
                .into_iter()
                .map(|(name, dir)| {
                    let texs = ["default", "pointer", "text", "wait", "move"]
                        .iter()
                        .filter_map(|c| cursors::preview(&dir, c))
                        .map(|(w, h, px)| ui.ctx().load_texture(format!("cur:{name}:{}", px.len()), ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &px), TextureOptions::LINEAR))
                        .collect();
                    (name, dir, texs)
                })
                .collect();
        }
        row(ui, "size", |ui| {
            ui.add(egui::Slider::new(&mut self.cfg.input.cursor_size, 16..=64).suffix(" px"));
            for s in [24, 32, 48] {
                if ui.small_button(s.to_string()).clicked() {
                    self.cfg.input.cursor_size = s;
                }
            }
        });
        section(ui, "installed — click to use");
        let cur = self.cfg.input.cursor_theme.clone();
        let mut choose = None;
        ui.horizontal_wrapped(|ui| {
            for (name, _, texs) in &self.desk.cursors {
                let sel = *name == cur;
                let (rect, resp) = ui.allocate_exact_size(Vec2::new(250.0, 96.0), Sense::click());
                let p = ui.painter_at(rect);
                p.rect_filled(rect, 14, if sel { accent.gamma_multiply(0.14) } else if resp.hovered() { Color32::from_rgb(30, 30, 36) } else { Color32::from_rgb(22, 22, 26) });
                p.rect_stroke(rect, 14, if sel { Stroke::new(2.0, accent) } else { Stroke::new(1.0, Color32::from_rgb(45, 45, 52)) }, StrokeKind::Inside);
                p.text(rect.min + Vec2::new(14.0, 12.0), egui::Align2::LEFT_TOP, name, egui::FontId::proportional(13.5), Color32::WHITE);
                for (i, t) in texs.iter().take(5).enumerate() {
                    let r = egui::Rect::from_min_size(rect.min + Vec2::new(14.0 + i as f32 * 44.0, 40.0), Vec2::splat(36.0));
                    p.image(t.id(), r, egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), Color32::WHITE);
                }
                if resp.clicked() {
                    choose = Some(name.clone());
                }
            }
        });
        if let Some(n) = choose {
            cursors::set_system_default(&n);
            self.cfg.input.cursor_theme = n;
        }
        section(ui, "get more from GitHub");
        let installed = cursors::installed();
        let busy = self.desk.cursor_dl.lock().unwrap().busy.clone();
        ui.horizontal_wrapped(|ui| {
            for pack in cursors::PACKS {
                let have = cursors::pack_installed(pack, &installed);
                let label = if have { RichText::new(format!("{}  (installed)", pack.name)).color(accent) } else { RichText::new(pack.name) };
                let b = ui.add_enabled(busy.is_none() && !have, egui::Button::new(label)).on_hover_text(pack.desc);
                if b.clicked() {
                    self.start_cursor_download(vec![pack.id]);
                }
            }
        });
        ui.horizontal(|ui| {
            let missing: Vec<&'static str> = cursors::PACKS.iter().filter(|p| !cursors::pack_installed(p, &installed)).map(|p| p.id).collect();
            let all = egui::Button::new(RichText::new(format!("Download all ({})", missing.len())).color(Color32::BLACK).strong()).fill(accent);
            if ui.add_enabled(busy.is_none() && !missing.is_empty(), all).clicked() {
                self.start_cursor_download(missing);
            }
            if busy.is_some() {
                ui.spinner();
            }
            ui.label(RichText::new(self.desk.cursor_dl.lock().unwrap().msg.clone()).color(Color32::from_gray(160)));
        });
        ui.label(
            RichText::new("Installed to ~/.local/share/icons. crywm and apps that use the cursor-shape protocol switch instantly; other apps pick it up next time they start.")
                .small()
                .color(Color32::from_gray(110)),
        );
    }

    fn start_cursor_download(&mut self, ids: Vec<&'static str>) {
        let dl = self.desk.cursor_dl.clone();
        dl.lock().unwrap().busy = Some(ids.join(", "));
        std::thread::spawn(move || {
            let mut ok = 0;
            let mut errs = vec![];
            for id in &ids {
                let Some(pack) = cursors::PACKS.iter().find(|p| p.id == *id) else { continue };
                dl.lock().unwrap().msg = format!("downloading {} …", pack.name);
                match cursors::install(pack) {
                    Ok(_) => ok += 1,
                    Err(e) => errs.push(format!("{}: {e}", pack.name)),
                }
            }
            let mut d = dl.lock().unwrap();
            d.busy = None;
            d.finished = true;
            d.msg = if errs.is_empty() { format!("Installed {ok} cursor pack(s).") } else { format!("Installed {ok}; failed: {}", errs.join("; ")) };
        });
    }
}
