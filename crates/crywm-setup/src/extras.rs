//! Desktop presets (Welcome page + Components), Default apps, Night light.

use cry_common::desktop::{self, CATEGORIES, PRESETS};
use eframe::egui::{self, Align2, Color32, FontId, Painter, Pos2, Rect, RichText, Stroke, StrokeKind, Vec2};

use crate::{card, section, Setup};

/// A tiny picture of the desktop: bar on top, dock at the bottom, windows.
fn preview(p: &Painter, r: Rect, id: &str, accent: Color32) {
    p.rect_filled(r, 6.0, Color32::from_rgb(30, 30, 38));
    let mut area = r.shrink(5.0);
    if id != "minimal" {
        let bar = Rect::from_min_size(area.min, Vec2::new(area.width(), 7.0));
        p.rect_filled(bar, 3.0, Color32::from_rgb(55, 55, 66));
        p.circle_filled(bar.left_center() + Vec2::new(6.0, 0.0), 2.0, accent);
        area.min.y += 11.0;
    }
    if id == "de" {
        let dock = Rect::from_center_size(Pos2::new(area.center().x, area.max.y - 4.0), Vec2::new(area.width() * 0.42, 8.0));
        p.rect_filled(dock, 3.0, Color32::from_rgb(55, 55, 66));
        for k in 0..4 {
            p.circle_filled(Pos2::new(dock.min.x + 6.0 + k as f32 * (dock.width() - 12.0) / 3.0, dock.center().y), 2.0, Color32::from_gray(170));
        }
        area.max.y -= 12.0;
    }
    let gap = 4.0;
    let master = Rect::from_min_max(area.min, Pos2::new(area.center().x - gap / 2.0, area.max.y));
    let top = Rect::from_min_max(Pos2::new(area.center().x + gap / 2.0, area.min.y), Pos2::new(area.max.x, area.center().y - gap / 2.0));
    let bot = Rect::from_min_max(Pos2::new(area.center().x + gap / 2.0, area.center().y + gap / 2.0), area.max);
    p.rect_filled(master, 3.0, Color32::from_rgb(44, 44, 54));
    p.rect_stroke(master, 3.0, Stroke::new(1.2, accent), StrokeKind::Inside);
    p.rect_filled(top, 3.0, Color32::from_rgb(40, 40, 48));
    p.rect_filled(bot, 3.0, Color32::from_rgb(40, 40, 48));
}

impl Setup {
    /// The three desktop presets as cards; picking one applies it at once.
    pub fn desktop_presets(&mut self, ui: &mut egui::Ui, accent: Color32) {
        section(ui, "your desktop — change it any time under Desktop, Components");
        ui.horizontal_wrapped(|ui| {
            for (id, name, desc) in PRESETS {
                let sel = self.cfg.general.desktop == *id;
                if card(ui, sel, accent, Vec2::new(262.0, 214.0), |p, r| {
                    let pr = Rect::from_min_size(r.min, Vec2::new(r.width(), 92.0));
                    preview(p, pr, id, accent);
                    p.text(Pos2::new(r.min.x, pr.max.y + 12.0), Align2::LEFT_TOP, *name, FontId::proportional(17.0), Color32::WHITE);
                    let g = p.layout(desc.to_string(), FontId::proportional(12.5), Color32::from_gray(150), r.width());
                    p.galley(Pos2::new(r.min.x, pr.max.y + 36.0), g, Color32::from_gray(150));
                }) {
                    desktop::apply_preset(&mut self.cfg, id);
                    self.preset_msg = match desktop::preset_defaults(id) {
                        Ok(v) if !v.is_empty() => format!("{name}: on. Default apps: {}", v.iter().map(|a| a.trim_end_matches(".desktop")).collect::<Vec<_>>().join(", ")),
                        Ok(_) => format!("{name}: on"),
                        Err(e) => format!("{name}: on, but the default apps couldn't be saved: {e}"),
                    };
                }
            }
        });
        if !self.preset_msg.is_empty() {
            ui.label(RichText::new(&self.preset_msg).small().color(accent));
        }
    }

    pub fn page_defaults(&mut self, ui: &mut egui::Ui, accent: Color32) {
        let apps = self.installed.get_or_insert_with(desktop::installed_apps).clone();
        ui.label(RichText::new("What opens your files and links. Saved in ~/.config/mimeapps.list, which every app reads.").color(Color32::from_gray(150)));
        ui.add_space(6.0);
        egui::Grid::new("defaults").num_columns(2).spacing(Vec2::new(24.0, 12.0)).show(ui, |ui| {
            for cat in CATEGORIES {
                ui.label(RichText::new(cat.name).size(14.5).color(Color32::WHITE));
                let fits = desktop::apps_for(&apps, cat);
                let cur = desktop::default_for(cat.mimes[0]);
                let cur_name = cur.as_ref().map(|id| apps.iter().find(|a| &a.id == id).map(|a| a.name.clone()).unwrap_or_else(|| id.trim_end_matches(".desktop").to_string()));
                let text = cur_name.unwrap_or_else(|| "not set".into());
                egui::ComboBox::from_id_salt(("def", cat.name)).selected_text(text).width(280.0).show_ui(ui, |ui| {
                    if fits.is_empty() {
                        ui.label(RichText::new("no installed app opens these").color(Color32::from_gray(130)));
                    }
                    for a in fits {
                        if ui.selectable_label(cur.as_deref() == Some(a.id.as_str()), &a.name).clicked() {
                            self.preset_msg = match desktop::set_category(cat, &a.id) {
                                Ok(()) => format!("{} now open with {}", cat.name, a.name),
                                Err(e) => format!("couldn't save: {e}"),
                            };
                        }
                    }
                });
                ui.end_row();
            }
        });
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new("Terminal (mod+Enter) and launcher (mod+d) are under Apps.").small().color(Color32::from_gray(120)));
            if ui.small_button("rescan apps").clicked() {
                self.installed = None;
            }
        });
        if !self.preset_msg.is_empty() {
            ui.label(RichText::new(&self.preset_msg).small().color(accent));
        }
    }

    pub fn page_night(&mut self, ui: &mut egui::Ui, accent: Color32) {
        let n = &mut self.cfg.night;
        ui.label(RichText::new("Warmer colours in the evening are easier on the eyes. Works on real monitors (not in a nested or headless crywm).\nToggle it from anywhere by binding \"night-light\" to a key.").color(Color32::from_gray(150)));
        ui.add_space(8.0);
        ui.checkbox(&mut n.enabled, RichText::new("Night light").size(15.0));
        ui.add_enabled_ui(n.enabled, |ui| {
            section(ui, "warmth");
            ui.horizontal(|ui| {
                let mut k = n.temperature as f32;
                ui.add(egui::Slider::new(&mut k, 2500.0..=6500.0).step_by(100.0).suffix(" K").show_value(true));
                n.temperature = k as u32;
                // what white turns into
                let [r, g, b] = cry_common::config::kelvin_rgb(n.temperature);
                let (sw, _) = ui.allocate_exact_size(Vec2::new(48.0, 22.0), egui::Sense::hover());
                ui.painter().rect_filled(sw, 6.0, Color32::from_rgb((r * 255.0) as u8, (g * 255.0) as u8, (b * 255.0) as u8));
                ui.label(RichText::new("white looks like this").small().color(Color32::from_gray(120)));
            });
            ui.horizontal(|ui| {
                for (label, k) in [("Gentle", 5000), ("Warm", 4000), ("Very warm", 3200)] {
                    if ui.selectable_label(n.temperature == k, label).clicked() {
                        n.temperature = k;
                    }
                }
            });
            section(ui, "when");
            ui.checkbox(&mut n.always, "all the time");
            ui.add_enabled_ui(!n.always, |ui| {
                ui.horizontal(|ui| {
                    ui.label("from");
                    ui.add(egui::TextEdit::singleline(&mut n.from).desired_width(76.0));
                    ui.label("to");
                    ui.add(egui::TextEdit::singleline(&mut n.to).desired_width(76.0));
                    let ok = |t: &str| t.split_once(':').is_some_and(|(h, m)| h.parse::<u32>().is_ok_and(|h| h < 24) && m.parse::<u32>().is_ok_and(|m| m < 60));
                    if !ok(&n.from) || !ok(&n.to) {
                        ui.label(RichText::new("use HH:MM, e.g. 20:00").color(Color32::from_rgb(255, 150, 120)));
                    }
                });
            });
        });
        let _ = accent;
    }
}
