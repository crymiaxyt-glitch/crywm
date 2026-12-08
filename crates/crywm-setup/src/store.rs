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
        _ => "plugin",
    }
}

impl Setup {
    pub fn page_store(&mut self, ui: &mut egui::Ui, accent: Color32) {
        let s = self.store.clone();
        let ctx = ui.ctx().clone();
        if s.lock().unwrap().entries.is_none() {
            refresh(&s, &ctx);
        }
        ui.label(RichText::new("Themes, wallpapers and look presets made by crywm people. Plugins are only colours, images and settings, never programs.").color(Color32::from_gray(150)));
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            let mut g = s.lock().unwrap();
            for (k, label) in [("", "All"), ("theme", "Themes"), ("wallpapers", "Wallpapers"), ("preset", "Presets"), ("installed", "Installed")] {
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
        let avail = ui.available_width();
        let cols = ((avail + 14.0) / (300.0 + 14.0)).floor().max(1.0) as usize;
        let w = (avail - 14.0 * (cols as f32 - 1.0)) / cols as f32;
        egui::Grid::new("store").spacing([14.0, 14.0]).show(ui, |ui| {
            for (i, e) in shown.iter().enumerate() {
                self.store_card(ui, e, w, accent, &installed, &busy);
                if (i + 1) % cols == 0 {
                    ui.end_row();
                }
            }
        });
    }

    fn store_card(&mut self, ui: &mut egui::Ui, e: &Entry, w: f32, accent: Color32, installed: &[Manifest], busy: &HashSet<String>) {
        let have = installed.iter().find(|m| m.id == e.id);
        let in_use = match e.kind.as_str() {
            "theme" => self.cfg.look.theme == e.id,
            _ => false,
        };
        ui.vertical(|ui| {
            ui.set_width(w);
            card(ui, in_use, accent, Vec2::new(w, 112.0), |p, r| {
                p.text(r.left_top(), Align2::LEFT_TOP, &e.name, FontId::proportional(16.0), Color32::WHITE);
                let by = if e.author.is_empty() { kind_label(&e.kind).to_string() } else { format!("{} · by {}", kind_label(&e.kind), e.author) };
                p.text(r.left_top() + Vec2::new(0.0, 22.0), Align2::LEFT_TOP, by, FontId::proportional(12.0), accent);
                let g = p.layout(e.description.clone(), FontId::proportional(12.5), Color32::from_gray(150), r.width());
                p.galley(r.left_top() + Vec2::new(0.0, 42.0), g, Color32::from_gray(150));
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
                    if m.kind != "wallpapers" && ui.add_enabled(!in_use, egui::Button::new(if in_use { "In use" } else { "Use" })).clicked() {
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
                } else if ui.button("Install").clicked() {
                    self.store_install(ui.ctx(), e.clone());
                }
            });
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
                Ok(()) => format!("installed {}: press Use to switch to it", e.name),
                Err(err) => format!("couldn't install {}: {err}", e.name),
            };
            ctx.request_repaint();
        });
    }
}
