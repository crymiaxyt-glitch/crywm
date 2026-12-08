//! sniffle — the crywm plugin store.
//! Themes, wallpapers and look presets, plus bar modules, scripts and launcher
//! add-ons (those run code: marked, and asked about before installing).
//!   sniffle             browse everything
//!   sniffle installed   start on what you have
//! CRYWM_STORE=<url> points it at another store (a folder: file:///path).

use cry_common::{
    config::{parse_color, Config},
    store::{self, Entry, Manifest},
};
use cry_shell::style::{fonts, theme};
use eframe::egui::{self, pos2, vec2, Align, Align2, Color32, FontId, Layout, Margin, Rect, RichText, Sense, Stroke, StrokeKind, Vec2};
use std::{
    collections::HashSet,
    sync::{Arc, Mutex},
    time::Instant,
};

const WARN: Color32 = Color32::from_rgb(255, 170, 120);
const SIDE: Color32 = Color32::from_rgb(17, 17, 21);
const BG: Color32 = Color32::from_rgb(12, 12, 15);
const CARD: Color32 = Color32::from_rgb(22, 22, 27);

/// (filter id, sidebar label, page title, page subtitle)
const CATS: &[(&str, &str, &str, &str)] = &[
    ("", "Discover", "Discover", "everything in the store"),
    ("theme", "Themes", "Themes", "colours for borders, panels and menus"),
    ("wallpapers", "Wallpapers", "Wallpapers", "image packs: mod+w cycles through them"),
    ("preset", "Presets", "Look presets", "gaps, borders, corners and shadows in one click"),
    ("bar-module", "Bar modules", "Bar modules", "little live readouts in your bar"),
    ("script", "Scripts", "Scripts", "programs that react to your windows and workspaces"),
    ("launcher", "Launcher", "Launcher add-ons", "type a keyword in the launcher to use them"),
];

fn hex(s: &str) -> Color32 {
    let c = parse_color(s);
    Color32::from_rgb((c[0] * 255.0) as u8, (c[1] * 255.0) as u8, (c[2] * 255.0) as u8)
}

fn kind_label(k: &str) -> &'static str {
    match k {
        "theme" => "theme",
        "wallpapers" => "wallpapers",
        "preset" => "look preset",
        "bar-module" => "bar module",
        "script" => "script",
        "launcher" => "launcher add-on",
        _ => "plugin",
    }
}

fn url() -> String {
    std::env::var("CRYWM_STORE").unwrap_or_default()
}

#[derive(Default)]
struct Shared {
    entries: Option<Result<Vec<Entry>, String>>,
    loading: bool,
    busy: HashSet<String>,
    msg: Option<(String, bool)>,
    likes: std::collections::HashMap<String, store::Likes>,
}

struct Sniffle {
    shared: Arc<Mutex<Shared>>,
    /// category filter, or "installed"
    cat: &'static str,
    query: String,
    /// the plugin shown in the side panel
    open: Option<String>,
    /// a code plugin waiting for "yes, install"
    confirm: Option<String>,
    installed: Vec<Manifest>,
    cfg: Config,
    last_read: Instant,
    logo: Option<egui::TextureHandle>,
    /// show the crywm team's plugins (on top); off = only community ones
    featured: bool,
    liked: HashSet<String>,
}

fn featured_off_file() -> std::path::PathBuf {
    store::plugins_dir().with_file_name("store-hide-featured")
}

impl Sniffle {
    fn new(cc: &eframe::CreationContext, start: &'static str) -> Sniffle {
        cc.egui_ctx.set_fonts(fonts());
        theme().apply(&cc.egui_ctx);
        cc.egui_ctx.all_styles_mut(|s| {
            s.visuals.panel_fill = BG;
            s.spacing.item_spacing = vec2(8.0, 6.0);
            s.spacing.button_padding = vec2(12.0, 5.0);
        });
        let s = Sniffle {
            shared: Default::default(),
            cat: start,
            query: String::new(),
            open: None,
            confirm: None,
            installed: store::installed(),
            cfg: Config::load().unwrap_or_default(),
            last_read: Instant::now(),
            featured: !featured_off_file().exists(),
            liked: store::liked(),
            logo: image::load_from_memory(include_bytes!("../../../assets/sniffle-128.png")).ok().map(|i| {
                let i = i.to_rgba8();
                let img = egui::ColorImage::from_rgba_unmultiplied([i.width() as usize, i.height() as usize], &i);
                cc.egui_ctx.load_texture("logo", img, egui::TextureOptions::LINEAR)
            }),
        };
        s.refresh(&cc.egui_ctx);
        s
    }

    fn refresh(&self, ctx: &egui::Context) {
        {
            let mut g = self.shared.lock().unwrap();
            if g.loading {
                return;
            }
            g.loading = true;
        }
        let (s, ctx) = (self.shared.clone(), ctx.clone());
        std::thread::spawn(move || {
            let r = store::fetch(&url());
            {
                let mut g = s.lock().unwrap();
                g.entries = Some(r);
                g.loading = false;
            }
            ctx.request_repaint();
            if let Ok(l) = store::likes(false) {
                s.lock().unwrap().likes = l;
                ctx.request_repaint();
            }
        });
    }

    fn say(&self, msg: impl Into<String>, bad: bool) {
        self.shared.lock().unwrap().msg = Some((msg.into(), bad));
    }

    /// The store's list, or what's installed when offline / on "Installed".
    fn entries(&self) -> Vec<Entry> {
        let from_disk = || {
            self.installed
                .iter()
                .map(|m| Entry {
                    id: m.id.clone(),
                    name: m.name.clone(),
                    author: m.author.clone(),
                    description: m.description.clone(),
                    kind: m.kind.clone(),
                    version: m.version.clone(),
                    files: vec![],
                    featured: false,
                    theme: m.theme.clone(),
                    run: m.run.clone(),
                })
                .collect::<Vec<_>>()
        };
        let g = self.shared.lock().unwrap();
        match (&g.entries, self.cat) {
            (_, "installed") | (Some(Err(_)), _) => from_disk(),
            (Some(Ok(v)), _) => v.clone(),
            (None, _) => vec![],
        }
    }

    fn in_use(&self, e: &Entry) -> bool {
        e.kind == "theme" && self.cfg.look.theme == e.id
    }

    fn install(&self, ctx: &egui::Context, e: Entry) {
        let s = self.shared.clone();
        s.lock().unwrap().busy.insert(e.id.clone());
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let r = store::install(&url(), &e);
            let kw = e.run.as_ref().map(|r| r.keyword.clone()).unwrap_or_default();
            let mut g = s.lock().unwrap();
            g.busy.remove(&e.id);
            g.msg = Some(match r {
                Ok(()) => (
                    match e.kind.as_str() {
                        "wallpapers" => format!("{} installed. mod+w cycles your wallpapers", e.name),
                        "bar-module" => format!("{} installed. it shows up in your bar in a few seconds", e.name),
                        "script" => format!("{} installed. crywm starts it in a few seconds", e.name),
                        "launcher" => format!("{} installed. open the launcher and type \"{kw} \"", e.name),
                        _ => format!("{} installed. press Use to switch to it", e.name),
                    },
                    false,
                ),
                Err(err) => (format!("couldn't install {}: {err}", e.name), true),
            });
            ctx.request_repaint();
        });
    }

    fn apply(&mut self, m: &Manifest) {
        let mut cfg = Config::load().unwrap_or_default();
        match store::apply(&mut cfg, m) {
            Ok(what) => match cfg.save() {
                Ok(_) => {
                    self.cfg = cfg;
                    self.say(format!("now using {what}"), false);
                }
                Err(e) => self.say(format!("couldn't save the crywm config: {e}"), true),
            },
            Err(e) => self.say(format!("{}: {e}", m.name), true),
        }
    }

    fn remove(&mut self, e: &Entry) {
        match store::remove(&e.id) {
            Ok(()) => self.say(format!("removed {}", e.name), false),
            Err(err) => self.say(format!("{}: {err}", e.name), true),
        }
        self.installed = store::installed();
    }

    // ---------------------------------------------------------------- ui

    fn sidebar(&mut self, ui: &mut egui::Ui, accent: Color32) {
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            if let Some(t) = &self.logo {
                ui.add(egui::Image::new(t).fit_to_exact_size(Vec2::splat(30.0)).tint(accent));
            }
            ui.label(RichText::new("sniffle").size(20.0).strong().color(Color32::WHITE));
        });
        ui.label(RichText::new("plugins for crywm").small().color(Color32::from_gray(120)));
        ui.add_space(14.0);
        let n_installed = self.installed.len();
        let mut nav = |ui: &mut egui::Ui, id: &'static str, label: &str, count: Option<usize>| {
            let sel = self.cat == id;
            let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 32.0), Sense::click());
            if sel || resp.hovered() {
                ui.painter().rect_filled(r, 8, if sel { accent.gamma_multiply(0.16) } else { Color32::from_white_alpha(6) });
            }
            if sel {
                ui.painter().rect_filled(Rect::from_min_size(r.min + vec2(0.0, 8.0), vec2(3.0, 16.0)), 2, accent);
            }
            let c = if sel { Color32::WHITE } else { Color32::from_gray(185) };
            ui.painter().text(r.left_center() + vec2(14.0, 0.0), Align2::LEFT_CENTER, label, FontId::proportional(14.0), c);
            if let Some(n) = count {
                ui.painter().text(r.right_center() - vec2(10.0, 0.0), Align2::RIGHT_CENTER, n.to_string(), FontId::proportional(12.0), Color32::from_gray(120));
            }
            if resp.clicked() {
                self.cat = id;
                self.open = None;
            }
            resp.on_hover_cursor(egui::CursorIcon::PointingHand);
        };
        for (id, label, _, _) in CATS {
            nav(ui, id, label, None);
        }
        ui.add_space(10.0);
        ui.separator();
        ui.add_space(4.0);
        nav(ui, "installed", "Installed", Some(n_installed));
        ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
            ui.add_space(6.0);
            if ui.add_sized([ui.available_width(), 30.0], egui::Button::new("Submit a plugin")).clicked() {
                let _ = std::process::Command::new("xdg-open").arg(store::SUBMIT_URL).spawn();
            }
        });
    }

    fn card(&mut self, ui: &mut egui::Ui, e: &Entry, w: f32, accent: Color32) {
        let code = store::runs_code(&e.kind);
        let have = self.installed.iter().any(|m| m.id == e.id);
        let busy = self.shared.lock().unwrap().busy.contains(&e.id);
        let (rect, resp) = ui.allocate_exact_size(vec2(w, 196.0), Sense::click());
        let p = ui.painter_at(rect);
        let open = self.open.as_deref() == Some(e.id.as_str());
        p.rect_filled(rect, 14, if resp.hovered() || open { Color32::from_rgb(28, 28, 34) } else { CARD });
        p.rect_stroke(rect, 14, Stroke::new(if open { 1.5 } else { 1.0 }, if open { accent } else { Color32::from_rgb(40, 40, 48) }), StrokeKind::Inside);
        // preview strip
        let pv = Rect::from_min_size(rect.min + vec2(10.0, 10.0), vec2(w - 20.0, 84.0));
        preview(&p, pv, e, accent);
        let x = rect.min.x + 16.0;
        let mut y = pv.max.y + 12.0;
        p.text(pos2(x, y), Align2::LEFT_TOP, &e.name, FontId::proportional(15.5), Color32::WHITE);
        if have || self.in_use(e) {
            let tag = if self.in_use(e) { "in use" } else { "installed" };
            p.text(pos2(rect.max.x - 16.0, y + 2.0), Align2::RIGHT_TOP, tag, FontId::proportional(11.5), accent);
        }
        y += 21.0;
        let by = if e.author.is_empty() { kind_label(&e.kind).to_string() } else { format!("{} · {}", kind_label(&e.kind), e.author) };
        let r = p.text(pos2(x, y), Align2::LEFT_TOP, by, FontId::proportional(11.5), Color32::from_gray(130));
        if e.featured {
            p.text(pos2(r.max.x + 6.0, y), Align2::LEFT_TOP, "★ featured", FontId::proportional(11.5), accent);
        }
        y += 19.0;
        let g = p.layout(e.description.clone(), FontId::proportional(12.5), Color32::from_gray(165), w - 32.0);
        p.galley(pos2(x, y), g, Color32::from_gray(165));
        if code {
            badge(&p, pos2(pv.max.x - 8.0, pv.min.y + 8.0), "runs code", WARN);
        }
        let likes = self.shared.lock().unwrap().likes.get(&e.id).map(|l| l.count).unwrap_or(0);
        let mine = self.liked.contains(&e.id);
        let heart = if mine { "♥" } else { "♡" };
        p.text(pos2(rect.max.x - 16.0, rect.max.y - 14.0), Align2::RIGHT_BOTTOM, format!("{heart} {likes}"), FontId::proportional(12.5), if mine { accent } else { Color32::from_gray(140) });
        if busy {
            badge(&p, pos2(pv.max.x - 8.0, pv.max.y - 26.0), "installing…", accent);
        }
        if resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
            self.open = if open { None } else { Some(e.id.clone()) };
            self.confirm = None;
        }
    }

    fn details(&mut self, ui: &mut egui::Ui, e: &Entry, accent: Color32) {
        let code = store::runs_code(&e.kind);
        let have = self.installed.iter().find(|m| m.id == e.id).cloned();
        let busy = self.shared.lock().unwrap().busy.contains(&e.id);
        ui.horizontal(|ui| {
            ui.label(RichText::new(&e.name).size(20.0).strong().color(Color32::WHITE));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button("✕").on_hover_text("close").clicked() {
                    self.open = None;
                }
            });
        });
        let by = if e.author.is_empty() { kind_label(&e.kind).to_string() } else { format!("{} by {}", kind_label(&e.kind), e.author) };
        ui.label(RichText::new(by).color(accent));
        if !e.version.is_empty() {
            ui.label(RichText::new(format!("version {}", e.version)).small().color(Color32::from_gray(120)));
        }
        let like = self.shared.lock().unwrap().likes.get(&e.id).cloned();
        let mine = self.liked.contains(&e.id);
        ui.horizontal(|ui| {
            let n = like.as_ref().map(|l| l.count).unwrap_or(0);
            let label = format!("{} {}", if mine { "♥" } else { "♡" }, if n == 1 { "1 like".to_string() } else { format!("{n} likes") });
            let btn = egui::Button::new(RichText::new(label).color(if mine { accent } else { Color32::from_gray(210) })).corner_radius(14);
            match like.as_ref().filter(|l| !l.url.is_empty()) {
                Some(l) => {
                    if ui.add(btn).on_hover_text("likes are 👍 on GitHub: this opens the page, give it a thumbs up").clicked() {
                        let _ = std::process::Command::new("xdg-open").arg(&l.url).spawn();
                        store::set_liked(&e.id);
                        self.liked.insert(e.id.clone());
                        self.say("give it a 👍 on the page that opened. the count updates in a few minutes", false);
                    }
                }
                None => {
                    ui.add_enabled(false, btn).on_disabled_hover_text("likes open for this plugin soon");
                }
            }
        });
        ui.add_space(8.0);
        let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 150.0), Sense::hover());
        preview(ui.painter(), r, e, accent);
        ui.add_space(10.0);
        ui.label(RichText::new(&e.description).color(Color32::from_gray(200)));
        ui.add_space(10.0);
        if let Some(r) = &e.run {
            let line = match e.kind.as_str() {
                "bar-module" => format!("runs {} every {} s and shows what it prints in your bar", r.exec, r.interval.max(1)),
                "script" => format!("crywm keeps {} running in the background", r.exec),
                "launcher" => format!("type \"{} something\" in the launcher; it asks {}", r.keyword, r.exec),
                _ => String::new(),
            };
            ui.label(RichText::new(line).color(Color32::from_gray(170)));
            ui.add_space(6.0);
        }
        if code {
            egui::Frame::NONE.fill(WARN.gamma_multiply(0.10)).corner_radius(10).inner_margin(Margin::same(10)).show(ui, |ui| {
                ui.label(RichText::new("this plugin runs a program on your computer. it was reviewed before it got into the store, but have a look at the code if you're unsure").small().color(WARN));
                if ui.link("view the code on github").clicked() {
                    let _ = std::process::Command::new("xdg-open").arg(store::source_url(&e.id)).spawn();
                }
            });
            ui.add_space(10.0);
        }
        ui.horizontal_wrapped(|ui| {
            if busy {
                ui.spinner();
                ui.label("installing…");
            } else if let Some(m) = &have {
                if matches!(m.kind.as_str(), "theme" | "preset") {
                    let using = self.in_use(e);
                    if ui.add_enabled(!using, egui::Button::new(RichText::new(if using { "In use" } else { "Use" }).strong()).fill(accent.gamma_multiply(0.35))).clicked() {
                        self.apply(m);
                    }
                }
                if ui.button("Remove").clicked() {
                    self.remove(e);
                }
            } else if code && self.confirm.as_deref() == Some(e.id.as_str()) {
                if ui.add(egui::Button::new(RichText::new("Install, I trust it").color(Color32::BLACK).strong()).fill(WARN)).clicked() {
                    self.confirm = None;
                    self.install(ui.ctx(), e.clone());
                }
                if ui.button("Cancel").clicked() {
                    self.confirm = None;
                }
            } else if ui.add(egui::Button::new(RichText::new("Install").strong()).fill(accent.gamma_multiply(0.35))).clicked() {
                if code {
                    self.confirm = Some(e.id.clone());
                } else {
                    self.install(ui.ctx(), e.clone());
                }
            }
        });
        if !e.files.is_empty() {
            ui.add_space(12.0);
            ui.label(RichText::new("FILES").size(11.0).color(Color32::from_gray(110)).strong());
            for f in &e.files {
                ui.label(RichText::new(f).monospace().small().color(Color32::from_gray(160)));
            }
        }
    }

    fn page(&mut self, ui: &mut egui::Ui, accent: Color32) {
        let (title, sub) = CATS
            .iter()
            .find(|c| c.0 == self.cat)
            .map(|c| (c.2, c.3))
            .unwrap_or(("Installed", "what you have: use, remove or look at them"));
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.label(RichText::new(title).size(24.0).strong().color(Color32::WHITE));
                ui.label(RichText::new(sub).color(Color32::from_gray(140)));
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let loading = self.shared.lock().unwrap().loading;
                if loading {
                    ui.spinner();
                } else if ui.button("Refresh").clicked() {
                    self.refresh(ui.ctx());
                }
                ui.add(egui::TextEdit::singleline(&mut self.query).hint_text("search plugins").desired_width(220.0));
                if self.cat != "installed" {
                    let r = ui.selectable_label(self.featured, if self.featured { "★ featured on" } else { "☆ featured off" }).on_hover_text("the crywm team's own plugins. turn off to see only what the community made");
                    if r.clicked() {
                        self.featured = !self.featured;
                        let f = featured_off_file();
                        if self.featured {
                            let _ = std::fs::remove_file(&f);
                        } else {
                            if let Some(d) = f.parent() {
                                let _ = std::fs::create_dir_all(d);
                            }
                            let _ = std::fs::write(&f, "");
                        }
                    }
                }
            });
        });
        ui.add_space(8.0);
        let (err, msg) = {
            let g = self.shared.lock().unwrap();
            (g.entries.as_ref().and_then(|r| r.as_ref().err().cloned()), g.msg.clone())
        };
        if let Some(e) = err {
            ui.label(RichText::new(format!("couldn't reach the store ({e}). showing what you have installed")).color(WARN));
        }
        if let Some((m, bad)) = msg {
            ui.horizontal(|ui| {
                ui.label(RichText::new(m).color(if bad { WARN } else { accent }));
                if ui.small_button("✕").clicked() {
                    self.shared.lock().unwrap().msg = None;
                }
            });
        }
        ui.add_space(6.0);
        let q = self.query.trim().to_lowercase();
        let all = self.entries();
        let likes = self.shared.lock().unwrap().likes.clone();
        let count = |e: &Entry| likes.get(&e.id).map(|l| l.count).unwrap_or(0);
        let store_view = self.cat != "installed";
        let mut shown: Vec<&Entry> = all
            .iter()
            .filter(|e| self.cat.is_empty() || self.cat == "installed" || e.kind == self.cat)
            .filter(|e| !store_view || self.featured || !e.featured)
            .filter(|e| q.is_empty() || format!("{} {} {} {}", e.name, e.author, e.description, kind_label(&e.kind)).to_lowercase().contains(&q))
            .collect();
        // featured first, then the most liked, then by name
        shown.sort_by(|a, b| b.featured.cmp(&a.featured).then(count(b).cmp(&count(a))).then(a.name.to_lowercase().cmp(&b.name.to_lowercase())));
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            if shown.is_empty() {
                ui.add_space(40.0);
                ui.vertical_centered(|ui| {
                    let loading = self.shared.lock().unwrap().loading;
                    let t = if loading {
                        "looking in the store…"
                    } else if self.cat == "installed" {
                        "nothing installed yet"
                    } else if !q.is_empty() {
                        "nothing matches that"
                    } else if !self.featured {
                        "no community plugins here yet. be the first: Submit a plugin (bottom left)"
                    } else {
                        "nothing here yet. make the first one?"
                    };
                    ui.label(RichText::new(t).color(Color32::from_gray(130)));
                });
                return;
            }
            let avail = ui.available_width() - 4.0;
            let cols = ((avail + 14.0) / (250.0 + 14.0)).floor().max(1.0) as usize;
            let w = ((avail - 14.0 * (cols as f32 - 1.0)) / cols as f32).floor();
            let (feat, rest): (Vec<&Entry>, Vec<&Entry>) = shown.iter().partition(|e| store_view && e.featured);
            let mut groups = vec![];
            if !feat.is_empty() {
                groups.push(("FEATURED · made by the crywm team", feat));
            }
            if !rest.is_empty() {
                groups.push((if store_view && !groups.is_empty() { "FROM THE COMMUNITY · most liked first" } else { "" }, rest));
            }
            for (title, list) in groups {
                if !title.is_empty() {
                    ui.label(RichText::new(title).size(11.5).strong().color(Color32::from_gray(120)));
                    ui.add_space(6.0);
                }
                for row in list.chunks(cols) {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 14.0;
                        for e in row {
                            self.card(ui, e, w, accent);
                        }
                    });
                    ui.add_space(14.0);
                }
                ui.add_space(6.0);
            }
        });
    }
}

fn badge(p: &egui::Painter, top_right: egui::Pos2, text: &str, c: Color32) {
    let g = p.layout_no_wrap(text.into(), FontId::proportional(11.0), c);
    let r = Rect::from_min_size(pos2(top_right.x - g.size().x - 12.0, top_right.y), g.size() + vec2(12.0, 6.0));
    p.rect_filled(r, 6, Color32::from_black_alpha(160));
    p.rect_filled(r, 6, c.gamma_multiply(0.15));
    p.galley(r.min + vec2(6.0, 3.0), g, c);
}

/// A little picture of what the plugin does.
fn preview(p: &egui::Painter, r: Rect, e: &Entry, accent: Color32) {
    match (&e.theme, e.kind.as_str()) {
        (Some(t), _) => {
            // a tiny desktop in the theme's colours
            p.rect_filled(r, 10, hex(&t.bg2));
            let bar = Rect::from_min_size(r.min + vec2(8.0, 7.0), vec2(r.width() - 16.0, 9.0));
            p.rect_filled(bar, 4, hex(&t.bg));
            p.circle_filled(bar.left_center() + vec2(8.0, 0.0), 2.5, hex(&t.active));
            let body = Rect::from_min_max(pos2(r.min.x + 8.0, bar.max.y + 6.0), r.max - vec2(8.0, 8.0));
            let left = Rect::from_min_max(body.min, pos2(body.center().x - 3.0, body.max.y));
            let right = Rect::from_min_max(pos2(body.center().x + 3.0, body.min.y), body.max);
            p.rect_filled(left, 6, hex(&t.bg));
            p.rect_stroke(left, 6, Stroke::new(2.0, hex(&t.active)), StrokeKind::Inside);
            p.rect_filled(right, 6, hex(&t.bg));
            p.rect_stroke(right, 6, Stroke::new(1.5, hex(&t.inactive)), StrokeKind::Inside);
            p.rect_filled(Rect::from_min_size(left.min + vec2(8.0, 8.0), vec2(left.width() * 0.5, 4.0)), 2, hex(&t.accent2));
        }
        (_, kind) => {
            p.rect_filled(r, 10, Color32::from_rgb(16, 16, 20));
            let c = r.center();
            let s = Stroke::new(2.0, accent.gamma_multiply(0.9));
            match kind {
                "preset" => {
                    for (i, (x, w)) in [(0.0, 0.34), (0.36, 0.28), (0.66, 0.34)].iter().enumerate() {
                        let rr = Rect::from_min_size(pos2(r.min.x + 14.0 + x * (r.width() - 28.0), r.min.y + 14.0), vec2(w * (r.width() - 28.0) - 4.0, r.height() - 28.0));
                        p.rect_stroke(rr, 4.0 + i as f32 * 4.0, s, StrokeKind::Inside);
                    }
                }
                "wallpapers" => {
                    let rr = Rect::from_center_size(c, vec2(70.0, 46.0));
                    p.rect_stroke(rr, 6, s, StrokeKind::Inside);
                    p.circle_filled(rr.min + vec2(18.0, 14.0), 5.0, accent);
                    p.line_segment([rr.left_bottom() + vec2(6.0, -6.0), rr.center() + vec2(4.0, 2.0)], s);
                    p.line_segment([rr.center() + vec2(4.0, 2.0), rr.right_bottom() - vec2(6.0, 6.0)], s);
                }
                "bar-module" => {
                    let bar = Rect::from_center_size(c, vec2(r.width() * 0.8, 22.0));
                    p.rect_filled(bar, 11, Color32::from_rgb(30, 30, 37));
                    // what it'd look like in the bar
                    let sample = match e.id.as_str() {
                        "uptime" => "up 3h",
                        "weather" => "☀ 18°C",
                        "cpu-temp" => "46°C",
                        "now-playing" => "▶ a song",
                        _ => e.name.as_str(),
                    };
                    let g = p.layout_no_wrap(sample.to_string(), FontId::proportional(10.5), Color32::WHITE);
                    let pw = g.size().x + 18.0;
                    let pill = Rect::from_center_size(bar.right_center() - vec2(pw / 2.0 + 12.0, 0.0), vec2(pw, 16.0));
                    p.rect_filled(pill, 8, accent.gamma_multiply(0.3));
                    p.galley(pill.center() - g.size() / 2.0, g, Color32::WHITE);
                    p.circle_filled(bar.left_center() + vec2(14.0, 0.0), 3.0, accent);
                }
                "launcher" => {
                    let bx = Rect::from_center_size(c, vec2(r.width() * 0.7, 26.0));
                    p.rect_filled(bx, 9, Color32::from_rgb(30, 30, 37));
                    let kw = e.run.as_ref().map(|r| r.keyword.as_str()).unwrap_or("");
                    p.text(bx.left_center() + vec2(12.0, 0.0), Align2::LEFT_CENTER, format!("{kw} …"), FontId::monospace(12.0), accent);
                }
                _ => {
                    // script: a terminal prompt
                    let bx = Rect::from_center_size(c, vec2(86.0, 52.0));
                    p.rect_stroke(bx, 8, s, StrokeKind::Inside);
                    p.text(bx.left_center() + vec2(10.0, 0.0), Align2::LEFT_CENTER, ">_", FontId::monospace(15.0), accent);
                }
            }
        }
    }
}

impl eframe::App for Sniffle {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        if self.last_read.elapsed().as_secs() >= 2 {
            self.installed = store::installed();
            self.cfg = Config::load().unwrap_or_default();
            self.last_read = Instant::now();
            theme().apply(&ctx);
        }
        let accent = theme().accent;
        let wide = ctx.content_rect().width() >= 720.0;
        if wide {
            egui::Panel::left("side").exact_size(200.0).resizable(false).frame(egui::Frame::NONE.fill(SIDE).inner_margin(Margin::same(12))).show(ui, |ui| self.sidebar(ui, accent));
        } else {
            egui::Panel::top("cats").frame(egui::Frame::NONE.fill(SIDE).inner_margin(Margin::same(8))).show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    for (id, label, _, _) in CATS.iter().chain([&("installed", "Installed", "", "")]) {
                        if ui.selectable_label(self.cat == *id, *label).clicked() {
                            self.cat = id;
                            self.open = None;
                        }
                    }
                });
            });
        }
        let open = self.open.clone().and_then(|id| self.entries().into_iter().find(|e| e.id == id));
        if let Some(e) = open {
            let w = (ctx.content_rect().width() * 0.36).clamp(280.0, 380.0);
            egui::Panel::right("details").exact_size(w).resizable(false).frame(egui::Frame::NONE.fill(SIDE).inner_margin(Margin::same(16))).show(ui, |ui| {
                egui::ScrollArea::vertical().show(ui, |ui| self.details(ui, &e, accent));
            });
        }
        egui::CentralPanel::default().frame(egui::Frame::NONE.fill(BG).inner_margin(Margin { left: 22, right: 16, top: 18, bottom: 8 })).show(ui, |ui| self.page(ui, accent));
        // test hook: open a plugin's details
        if let Ok(id) = std::env::var("SNIFFLE_OPEN") {
            if self.open.is_none() && self.entries().iter().any(|e| e.id == id) {
                self.open = Some(id);
                if std::env::var_os("SNIFFLE_CONFIRM").is_some() {
                    self.confirm = self.open.clone();
                }
                // SAFETY: single-threaded at this point in the frame; only a test hook
                unsafe { std::env::remove_var("SNIFFLE_OPEN") };
            }
        }
    }
}

fn main() -> eframe::Result {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "-h" || a == "--help") {
        println!("{}", include_str!("main.rs").lines().take_while(|l| l.starts_with("//!")).map(|l| l.trim_start_matches("//!").strip_prefix(' ').unwrap_or("")).collect::<Vec<_>>().join("\n"));
        return Ok(());
    }
    let start: &'static str = match args.first().map(String::as_str) {
        Some("installed") => "installed",
        Some(k) => CATS.iter().find(|c| c.0 == k).map(|c| c.0).unwrap_or(""),
        None => "",
    };
    let icon = image::load_from_memory(include_bytes!("../../../assets/sniffle-64.png")).ok().map(|i| {
        let i = i.to_rgba8();
        egui::IconData { width: i.width(), height: i.height(), rgba: i.into_raw() }
    });
    let mut vp = egui::ViewportBuilder::default().with_title("sniffle").with_app_id("sniffle").with_inner_size([1100.0, 720.0]).with_min_inner_size([420.0, 360.0]);
    if let Some(i) = icon {
        vp = vp.with_icon(i);
    }
    let opts = eframe::NativeOptions { viewport: vp, ..Default::default() };
    eframe::run_native(
        "sniffle",
        opts,
        Box::new(move |cc| Ok(Box::new(Sniffle::new(cc, start)))),
    )
}
