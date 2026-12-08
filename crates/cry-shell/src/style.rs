//! Colors come from crywm's own config, so every cry-* app matches the theme
//! you picked — and follows it live when you change it.

use cry_common::config::{config_path, parse_color, Config};
use egui::{Color32, CornerRadius, FontId, Stroke, TextStyle};

#[derive(Clone)]
pub struct Theme {
    pub accent: Color32,
    pub accent2: Color32,
    pub inactive: Color32,
    pub bg: Color32,
    pub bg2: Color32,
    /// panel background
    pub panel: Color32,
    pub fg: Color32,
    pub dim: Color32,
    mtime: Option<std::time::SystemTime>,
}

pub fn c32(s: &str) -> Color32 {
    let c = parse_color(s);
    Color32::from_rgba_unmultiplied((c[0] * 255.0) as u8, (c[1] * 255.0) as u8, (c[2] * 255.0) as u8, (c[3] * 255.0) as u8)
}

impl Theme {
    pub fn load() -> Theme {
        let cfg = Config::load().unwrap_or_default();
        let l = &cfg.look;
        let accent = c32(&l.active);
        let accent2 = if l.active_gradient.is_empty() { accent } else { c32(&l.active_gradient) };
        let bg2 = c32(&l.background2);
        Theme {
            accent,
            accent2,
            inactive: c32(&l.inactive),
            bg: c32(&l.background),
            bg2,
            // panels take a deep shade of the theme's background, so every theme tints them
            panel: Color32::from_rgb(14, 14, 17).lerp_to_gamma(Color32::from_rgb(bg2.r(), bg2.g(), bg2.b()), 0.55),
            fg: Color32::from_rgb(232, 232, 238),
            dim: Color32::from_rgb(140, 140, 152),
            mtime: cry_common::apps::mtime(&config_path()),
        }
    }

    /// True when crywm's config changed (theme may have changed).
    pub fn reload_if_changed(&mut self) -> bool {
        let m = cry_common::apps::mtime(&config_path());
        if m != self.mtime {
            *self = Theme::load();
            return true;
        }
        false
    }

    pub fn apply(&self, ctx: &egui::Context) {
        let accent = self.accent;
        ctx.all_styles_mut(|s| {
            s.visuals = egui::Visuals::dark();
            let v = &mut s.visuals;
            v.panel_fill = Color32::TRANSPARENT;
            v.window_fill = self.panel;
            v.extreme_bg_color = Color32::from_rgb(8, 8, 10);
            v.selection.bg_fill = accent.gamma_multiply(0.35);
            v.selection.stroke = Stroke::new(1.0, accent);
            v.override_text_color = Some(self.fg);
            for w in [&mut v.widgets.inactive, &mut v.widgets.hovered, &mut v.widgets.active, &mut v.widgets.noninteractive] {
                w.corner_radius = CornerRadius::same(8);
            }
            v.widgets.inactive.weak_bg_fill = Color32::from_white_alpha(10);
            v.widgets.hovered.weak_bg_fill = Color32::from_white_alpha(22);
            v.widgets.active.weak_bg_fill = accent.gamma_multiply(0.5);
            s.text_styles.insert(TextStyle::Body, FontId::proportional(14.0));
            s.text_styles.insert(TextStyle::Button, FontId::proportional(14.0));
            s.text_styles.insert(TextStyle::Small, FontId::proportional(12.0));
            s.text_styles.insert(TextStyle::Heading, FontId::proportional(22.0));
            s.interaction.selectable_labels = false;
        });
    }
}

/// egui's fonts plus installed fallbacks (emoji, symbols, CJK) — loaded once.
pub fn fonts() -> egui::FontDefinitions {
    static F: std::sync::OnceLock<egui::FontDefinitions> = std::sync::OnceLock::new();
    F.get_or_init(|| {
        let mut defs = egui::FontDefinitions::default();
        for (name, path) in cry_common::fonts::fallbacks() {
            let Ok(bytes) = std::fs::read(&path) else { continue };
            defs.font_data.insert(name.into(), std::sync::Arc::new(egui::FontData::from_owned(bytes)));
            for fam in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
                defs.families.entry(fam).or_default().push(name.into());
            }
        }
        defs
    })
    .clone()
}

/// Theme shared across the app; refreshed by cry-shell.
pub fn theme() -> Theme {
    thread_local! {
        static T: std::cell::RefCell<(Theme, std::time::Instant)> = std::cell::RefCell::new((Theme::load(), std::time::Instant::now()));
    }
    T.with(|t| {
        let mut t = t.borrow_mut();
        if t.1.elapsed().as_millis() > 1000 {
            t.0.reload_if_changed();
            t.1 = std::time::Instant::now();
        }
        t.0.clone()
    })
}

/// A rounded, translucent panel with a hairline border — the look of every cry app.
pub fn panel(p: &egui::Painter, rect: egui::Rect, radius: f32, opacity: f32) {
    let t = theme();
    // soft shadow
    for i in 1..=6 {
        let a = (opacity * 22.0 / i as f32) as u8;
        p.rect_filled(rect.expand(i as f32 * 1.5), radius + i as f32 * 1.5, Color32::from_black_alpha(a));
    }
    let bg = Color32::from_rgba_unmultiplied(t.panel.r(), t.panel.g(), t.panel.b(), (opacity * 255.0) as u8);
    p.rect_filled(rect, radius, bg);
    p.rect_stroke(rect, radius, Stroke::new(1.0, Color32::from_white_alpha(18)), egui::StrokeKind::Inside);
}
