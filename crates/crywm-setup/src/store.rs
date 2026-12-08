//! Settings → Plugin store: browse, install, use and remove plugins.
use crate::{card, hex, Setup};
use cry_common::store::{self, Entry, Manifest};
use eframe::egui::{self, Align2, Color32, FontId, Pos2, Rect, RichText, Vec2};
use std::{
    collections::HashSet,
    sync::{Arc, Mutex},
};

#[derive(Default)]
pub struct StoreUi {
    /// a code plugin waiting for "yes, install it"
    pub confirm: Option<String>,
    /// None = not loaded yet
    pub entries: Option<Result<Vec<Entry>, String>>,
    pub loading: bool,
    pub busy: HashSet<String>,
    pub msg: String,
    pub kind: &'static str,
    pub query: String,
}

pub type Shared = Arc<Mutex<StoreUi>>;

fn url() -> String {
    std::env::var("CRYWM_STORE").unwrap_or_default()
}

fn refresh(s: &Shared, ctx: &egui::Context) {
    {
        let mut g = s.lock().unwrap();
        if g.loading {
            return;
        }
        g.loading = true;
    }
    let (s, ctx) = (s.clone(), ctx.clone());
    std::thread::spawn(move || {
        let r = store::fetch(&url());
        let mut g = s.lock().unwrap();
        g.entries = Some(r);
        g.loading = false;
        ctx.request_repaint();
    });
}

fn kind_label(k: &str) -> &'static str {
    match k {
        "theme" => "theme",
        "wallpapers" => "wallpapers",
        "preset" => "look preset",
        "bar-module" => "bar module",
        "script" => "script",
        "launcher" => "launcher",
        _ => "plugin",
    }
}

const WARN: Color32 = Color32::from_rgb(255, 170, 120);

impl Setup {
    pub fn page_store(&mut self, ui: &mut egui::Ui, accent: Color32) {
        let s = self.store.clone();
        let ctx = ui.ctx().clone();
        if s.lock().unwrap().entries.is_none() {
            refresh(&s, &ctx);
        }
        // measured before anything can widen the page
        let avail = ui.available_width();
        ui.label(RichText::new("Themes, wallpapers, presets, bar modules, scripts and launcher add-ons made by crywm people. Ones marked \"runs code\" run a program on your computer, so look at the code first.").color(Color32::from_gray(150)));
        ui.add_space(8.0);
        ui.horizontal_wrapped(|ui| {
            ui.set_max_width(avail);
            let mut g = s.lock().unwrap();
            for (k, label) in [
                ("", "All"),
                ("theme", "Themes"),
                ("wallpapers", "Wallpapers"),
                ("preset", "Presets"),
                ("bar-module", "Bar"),
                ("script", "Scripts"),
                ("launcher", "Launcher"),
                ("installed", "Installed"),
            ] {
                if ui.selectable_label(g.kind == k, label).clicked() {
                    g.kind = k;
                }
            }
            ui.add_space(8.0);
            ui.add(egui::TextEdit::singleline(&mut g.query).hint_text("search").desired_width(180.0));
            drop(g);
            if ui.button("Refresh").clicked() {
                refresh(&s, &ctx);
            }
            if ui.button("Submit a plugin").clicked() {
                let _ = std::process::Command::new("xdg-open").arg(store::SUBMIT_URL).spawn();
            }
        });
        ui.add_space(10.0);

        let installed: Vec<Manifest> = store::installed();
        let g = s.lock().unwrap();
        let (kind, q) = (g.kind, g.query.trim().to_lowercase());
        let msg = g.msg.clone();
        let busy = g.busy.clone();
        let confirm = g.confirm.clone();
        let loading = g.loading;
        // what to show: the store's list, or (Installed / offline) what's on disk
        let list: Vec<Entry> = match (&g.entries, kind) {
            (_, "installed") | (Some(Err(_)), _) => installed
                .iter()
                .map(|m| Entry {
                    id: m.id.clone(),
                    name: m.name.clone(),
                    author: m.author.clone(),
                    description: m.description.clone(),
                    kind: m.kind.clone(),
                    version: m.version.clone(),
                    files: vec![],
                    theme: m.theme.clone(),
                    run: m.run.clone(),
                })
                .collect(),
            (Some(Ok(v)), _) => v.clone(),
            (None, _) => vec![],
        };
        let err = match &g.entries {
            Some(Err(e)) => Some(e.clone()),
            _ => None,
        };
        drop(g);
        if loading {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("loading the store…");
            });
        }
        if let Some(e) = err {
            ui.label(RichText::new(format!("couldn't load the store: {e}")).color(Color32::from_rgb(255, 170, 120)));
        }
        if !msg.is_empty() {
            ui.label(RichText::new(&msg).color(accent));
        }
        ui.add_space(6.0);

        let shown: Vec<&Entry> = list
            .iter()
            .filter(|e| kind.is_empty() || kind == "installed" || e.kind == kind)
            .filter(|e| q.is_empty() || format!("{} {} {} {}", e.name, e.author, e.description, e.kind).to_lowercase().contains(&q))
            .collect();
        if shown.is_empty() && !loading {
            ui.label(RichText::new(if kind == "installed" { "nothing installed yet" } else { "nothing here" }).weak());
        }
        let cols = ((avail + 14.0) / (300.0 + 14.0)).floor().max(1.0) as usize;
        let w = (avail - 14.0 * (cols as f32 - 1.0)) / cols as f32;
        egui::Grid::new("store").spacing([14.0, 14.0]).show(ui, |ui| {
            for (i, e) in shown.iter().enumerate() {
                self.store_card(ui, e, w, accent, &installed, &busy, confirm.as_deref());
                if (i + 1) % cols == 0 {
                    ui.end_row();
                }
            }
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn store_card(&mut self, ui: &mut egui::Ui, e: &Entry, w: f32, accent: Color32, installed: &[Manifest], busy: &HashSet<String>, confirm: Option<&str>) {
        let code = store::runs_code(&e.kind);
        let have = installed.iter().find(|m| m.id == e.id);
        let in_use = match e.kind.as_str() {
            "theme" => self.cfg.look.theme == e.id,
            _ => false,
        };
        ui.vertical(|ui| {
            ui.set_width(w);
            card(ui, in_use, accent, Vec2::new(w, 112.0), |p, r| {
                p.text(r.left_top(), Align2::LEFT_TOP, &e.name, FontId::proportional(16.0), Color32::WHITE);
                if code {
                    let b = p.layout_no_wrap("runs code".into(), FontId::proportional(11.0), WARN);
                    let br = Rect::from_min_size(Pos2::new(r.max.x - b.size().x - 12.0, r.min.y), b.size() + Vec2::new(12.0, 6.0));
                    p.rect_filled(br, 6, WARN.gamma_multiply(0.15));
                    p.galley(br.min + Vec2::new(6.0, 3.0), b, WARN);
                }
                let by = if e.author.is_empty() { kind_label(&e.kind).to_string() } else { format!("{} · by {}", kind_label(&e.kind), e.author) };
                p.text(r.left_top() + Vec2::new(0.0, 22.0), Align2::LEFT_TOP, by, FontId::proportional(12.0), accent);
                let g = p.layout(e.description.clone(), FontId::proportional(12.5), Color32::from_gray(150), r.width());
                p.galley(r.left_top() + Vec2::new(0.0, 42.0), g, Color32::from_gray(150));
                if let Some(kw) = e.run.as_ref().map(|r| r.keyword.as_str()).filter(|k| !k.is_empty()) {
                    p.text(Pos2::new(r.min.x, r.max.y), Align2::LEFT_BOTTOM, format!("type \"{kw} …\" in the launcher"), FontId::monospace(11.5), Color32::from_gray(170));
                }
                if let Some(t) = &e.theme {
                    let y = r.max.y - 18.0;
                    for (i, c) in [&t.active, &t.accent2, &t.inactive, &t.bg, &t.bg2].iter().enumerate() {
                        let rc = Rect::from_min_size(Pos2::new(r.min.x + i as f32 * 28.0, y), Vec2::new(22.0, 18.0));
                        p.rect_filled(rc, 5, hex(c));
                    }
                }
            });
            ui.horizontal(|ui| {
                if busy.contains(&e.id) {
                    ui.spinner();
                    ui.label("working…");
                } else if let Some(m) = have {
                    if !code && m.kind != "wallpapers" && ui.add_enabled(!in_use, egui::Button::new(if in_use { "In use" } else { "Use" })).clicked() {
                        let res = store::apply(&mut self.cfg, m);
                        self.store.lock().unwrap().msg = match res {
                            Ok(what) => format!("now using {what}"),
                            Err(err) => format!("{}: {err}", m.name),
                        };
                    }
                    if ui.button("Remove").clicked() {
                        let r = store::remove(&e.id);
                        let mut g = self.store.lock().unwrap();
                        g.msg = match r {
                            Ok(()) => format!("removed {}", e.name),
                            Err(err) => format!("{}: {err}", e.name),
                        };
                                    }
                } else if code && confirm == Some(e.id.as_str()) {
                    if ui.button(RichText::new("Install, I trust it").color(WARN)).clicked() {
                        self.store.lock().unwrap().confirm = None;
                        self.store_install(ui.ctx(), e.clone());
                    }
                    if ui.button("Cancel").clicked() {
                        self.store.lock().unwrap().confirm = None;
                    }
                } else if ui.button("Install").clicked() {
                    if code {
                        self.store.lock().unwrap().confirm = Some(e.id.clone());
                    } else {
                        self.store_install(ui.ctx(), e.clone());
                    }
                }
                if code && ui.link("view code").clicked() {
                    let _ = std::process::Command::new("xdg-open").arg(store::source_url(&e.id)).spawn();
                }
            });
            if code && confirm == Some(e.id.as_str()) && have.is_none() {
                ui.label(RichText::new(format!("this runs {} on your computer whenever crywm wants it. only install it if you trust the author or read the code", e.run.as_ref().map(|r| r.exec.as_str()).unwrap_or("a program"))).small().color(WARN));
            }
        });
    }

    fn store_install(&mut self, ctx: &egui::Context, e: Entry) {
        let s = self.store.clone();
        s.lock().unwrap().busy.insert(e.id.clone());
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let r = store::install(&url(), &e);
            let mut g = s.lock().unwrap();
            g.busy.remove(&e.id);
                g.msg = match r {
                Ok(()) if e.kind == "wallpapers" => format!("installed {}: mod+w cycles your wallpapers", e.name),
                Ok(()) if e.kind == "bar-module" => format!("installed {}: it shows up in the bar in a few seconds", e.name),
                Ok(()) if e.kind == "script" => format!("installed {}: crywm starts it in a few seconds", e.name),
                Ok(()) if e.kind == "launcher" => format!("installed {}: open the launcher and type {} then a space", e.name, e.run.as_ref().map(|r| r.keyword.as_str()).unwrap_or("")),
                Ok(()) => format!("installed {}: press Use to switch to it", e.name),
                Err(err) => format!("couldn't install {}: {err}", e.name),
            };
            ctx.request_repaint();
        });
    }
}
