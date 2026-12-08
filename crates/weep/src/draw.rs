#![allow(deprecated)]
//! Drawing bits shared by weep's chrome, pages and wizard: colors, easing,
//! vector icons and a few widgets (switches, buttons, cards, site icons).

use crate::settings;
use egui::{pos2, vec2, Align2, Color32, FontId, Pos2, Rect, Response, Sense, Shape, Stroke, StrokeKind, Ui};
use std::hash::Hash;

pub const BG: Color32 = Color32::from_rgb(11, 11, 15);
pub const BAR: Color32 = Color32::from_rgb(22, 22, 28);
pub const FIELD: Color32 = Color32::from_rgb(12, 12, 16);
pub const CARD: Color32 = Color32::from_rgb(20, 20, 26);
pub const PAGE: Color32 = Color32::from_rgb(15, 15, 20);

/// crywm's theme, with weep's own accent if one was picked.
pub fn th() -> cry_shell::style::Theme {
    let mut t = cry_shell::style::theme();
    let a = settings::with(|s| s.accent.clone());
    if a.starts_with('#') && a.len() == 7 {
        let c = cry_shell::style::c32(&a);
        t.accent = c;
        t.accent2 = lerp_color(c, Color32::WHITE, 0.35);
    }
    t
}

pub fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let l = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgba_unmultiplied(l(a.r(), b.r()), l(a.g(), b.g()), l(a.b(), b.b()), l(a.a(), b.a()))
}

// ───────────── motion ─────────────

pub fn motion() -> bool {
    settings::with(|s| s.motion)
}

pub fn ease_out(t: f32) -> f32 {
    1.0 - (1.0 - t.clamp(0.0, 1.0)).powi(3)
}

/// 0 → 1 as `on` turns true (eased), instant with reduced motion.
pub fn anim(ctx: &egui::Context, id: impl Hash + std::fmt::Debug, on: bool, secs: f32) -> f32 {
    let secs = if motion() { secs } else { 0.0 };
    ctx.animate_bool_with_time_and_easing(egui::Id::new(id), on, secs, ease_out)
}

/// Glide toward a value.
pub fn glide(ctx: &egui::Context, id: impl Hash + std::fmt::Debug, v: f32, secs: f32) -> f32 {
    let secs = if motion() { secs } else { 0.0 };
    ctx.animate_value_with_time(egui::Id::new(id), v, secs)
}

/// Seconds since `id` was first seen this run (for one-shot entrance animations).
pub fn age(ctx: &egui::Context, id: impl Hash + std::fmt::Debug) -> f32 {
    let id = egui::Id::new(id);
    let now = ctx.input(|i| i.time);
    let born = ctx.data_mut(|d| *d.get_temp_mut_or_insert_with(id, || now));
    let a = (now - born) as f32;
    if a < 1.5 && motion() {
        ctx.request_repaint();
    }
    if motion() { a } else { 10.0 }
}

/// Reset an entrance animation so it plays again.
pub fn replay(ctx: &egui::Context, id: impl Hash + std::fmt::Debug) {
    ctx.data_mut(|d| d.remove::<f64>(egui::Id::new(id)));
}

// ───────────── icons ─────────────

pub fn arrow(p: &egui::Painter, r: Rect, c: Color32, left: bool) {
    let st = Stroke::new(1.8, c);
    let (a, b) = if left { (r.right_center(), r.left_center()) } else { (r.left_center(), r.right_center()) };
    p.line_segment([a, b], st);
    let d = if left { 1.0 } else { -1.0 };
    let h = r.height() * 0.42;
    p.line_segment([b, b + vec2(d * h, -h)], st);
    p.line_segment([b, b + vec2(d * h, h)], st);
}

pub fn reload_icon(p: &egui::Painter, r: Rect, c: Color32, spin: f32) {
    let st = Stroke::new(1.8, c);
    let cen = r.center();
    let rad = r.width() * 0.45;
    let a0 = -0.3 + spin;
    let pts: Vec<Pos2> = (0..=24).map(|i| cen + angle(a0 + i as f32 / 24.0 * 5.2) * rad).collect();
    p.add(Shape::line(pts, st));
    let tip = cen + angle(a0) * rad;
    let (s, co) = (spin.sin(), spin.cos());
    let rot = |v: egui::Vec2| vec2(v.x * co - v.y * s, v.x * s + v.y * co);
    p.line_segment([tip, tip + rot(vec2(-4.5, -1.0))], st);
    p.line_segment([tip, tip + rot(vec2(0.5, -4.8))], st);
}

fn angle(a: f32) -> egui::Vec2 {
    vec2(a.cos(), a.sin())
}

pub fn cross(p: &egui::Painter, r: Rect, c: Color32, w: f32) {
    let st = Stroke::new(w, c);
    p.line_segment([r.left_top(), r.right_bottom()], st);
    p.line_segment([r.right_top(), r.left_bottom()], st);
}

pub fn plus(p: &egui::Painter, c: Pos2, h: f32, col: Color32, w: f32) {
    let st = Stroke::new(w, col);
    p.line_segment([c - vec2(h, 0.0), c + vec2(h, 0.0)], st);
    p.line_segment([c - vec2(0.0, h), c + vec2(0.0, h)], st);
}

pub fn lock_icon(p: &egui::Painter, r: Rect, c: Color32) {
    let body = Rect::from_min_max(pos2(r.min.x + 1.0, r.center().y - 1.0), pos2(r.max.x - 1.0, r.max.y));
    p.rect_filled(body, 2.0, c);
    let cen = pos2(r.center().x, r.center().y - 1.0);
    let rad = r.width() * 0.3;
    let pts: Vec<Pos2> = (0..=12)
        .map(|i| {
            let a = std::f32::consts::PI + i as f32 / 12.0 * std::f32::consts::PI;
            cen + vec2(a.cos() * rad, a.sin() * rad * 1.3)
        })
        .collect();
    p.add(Shape::line(pts, Stroke::new(1.6, c)));
}

pub fn shield_icon(p: &egui::Painter, r: Rect, c: Color32, filled: bool) {
    let (x0, x1, y0, y1) = (r.min.x + 1.0, r.max.x - 1.0, r.min.y, r.max.y);
    let cx = r.center().x;
    let pts = vec![pos2(cx, y0), pos2(x1, y0 + 3.0), pos2(x1, r.center().y), pos2(cx, y1), pos2(x0, r.center().y), pos2(x0, y0 + 3.0)];
    if filled {
        p.add(Shape::convex_polygon(pts, c, Stroke::NONE));
    } else {
        p.add(Shape::closed_line(pts, Stroke::new(1.6, c)));
    }
}

pub fn dots_icon(p: &egui::Painter, r: Rect, c: Color32) {
    for i in -1..=1 {
        p.circle_filled(r.center() + vec2(i as f32 * 5.0, 0.0), 1.8, c);
    }
}

pub fn download_icon(p: &egui::Painter, r: Rect, c: Color32) {
    let st = Stroke::new(1.8, c);
    let top = pos2(r.center().x, r.min.y);
    let bot = pos2(r.center().x, r.max.y - 4.0);
    p.line_segment([top, bot], st);
    p.line_segment([bot, bot + vec2(-4.5, -4.5)], st);
    p.line_segment([bot, bot + vec2(4.5, -4.5)], st);
    p.line_segment([pos2(r.min.x, r.max.y), pos2(r.max.x, r.max.y)], st);
}

pub fn star(p: &egui::Painter, c: Pos2, r: f32, col: Color32, filled: bool) {
    let pts: Vec<Pos2> = (0..10)
        .map(|i| {
            let a = -std::f32::consts::FRAC_PI_2 + i as f32 * std::f32::consts::PI / 5.0;
            let rr = if i % 2 == 0 { r } else { r * 0.45 };
            c + angle(a) * rr
        })
        .collect();
    if filled {
        // star isn't convex: fan of triangles from the center
        for i in 0..10 {
            p.add(Shape::convex_polygon(vec![c, pts[i], pts[(i + 1) % 10]], col, Stroke::NONE));
        }
    } else {
        p.add(Shape::closed_line(pts, Stroke::new(1.5, col)));
    }
}

pub fn glass(p: &egui::Painter, c: Pos2, col: Color32) {
    p.circle_stroke(c - vec2(1.5, 1.5), 5.5, Stroke::new(1.8, col));
    p.line_segment([c + vec2(2.6, 2.6), c + vec2(6.5, 6.5)], Stroke::new(1.8, col));
}

/// The private-tab mask.
pub fn mask(p: &egui::Painter, c: Pos2, w: f32, col: Color32) {
    let h = w * 0.42;
    let pts = vec![
        c + vec2(-w / 2.0, -h / 2.0),
        c + vec2(w / 2.0, -h / 2.0),
        c + vec2(w / 2.0, h * 0.1),
        c + vec2(w * 0.28, h / 2.0),
        c + vec2(w * 0.08, h * 0.25),
        c + vec2(-w * 0.08, h * 0.25),
        c + vec2(-w * 0.28, h / 2.0),
        c + vec2(-w / 2.0, h * 0.1),
    ];
    p.add(Shape::closed_line(pts, Stroke::new(1.5, col)));
    p.circle_filled(c + vec2(-w * 0.22, -h * 0.02), w * 0.09, col);
    p.circle_filled(c + vec2(w * 0.22, -h * 0.02), w * 0.09, col);
}

pub fn speaker(p: &egui::Painter, c: Pos2, col: Color32, muted: bool) {
    let pts = vec![c + vec2(-6.0, -2.5), c + vec2(-3.0, -2.5), c + vec2(1.0, -6.0), c + vec2(1.0, 6.0), c + vec2(-3.0, 2.5), c + vec2(-6.0, 2.5)];
    p.add(Shape::closed_line(pts, Stroke::new(1.4, col)));
    if muted {
        cross(p, Rect::from_center_size(c + vec2(5.0, 0.0), vec2(5.0, 5.0)), col, 1.4);
    } else {
        p.add(Shape::line((0..=8).map(|i| c + vec2(2.5, 0.0) + angle(-0.8 + i as f32 * 0.2) * 4.5).collect(), Stroke::new(1.4, col)));
    }
}

pub fn gear(p: &egui::Painter, c: Pos2, r: f32, col: Color32) {
    let pts: Vec<Pos2> = (0..48)
        .map(|i| {
            let a = i as f32 / 48.0 * std::f32::consts::TAU;
            let tooth = ((i / 3) % 2 == 0) as i32 as f32;
            c + angle(a) * (r * (0.78 + 0.22 * tooth))
        })
        .collect();
    p.add(Shape::closed_line(pts, Stroke::new(1.5, col)));
    p.circle_stroke(c, r * 0.32, Stroke::new(1.5, col));
}

pub fn spinner(p: &egui::Painter, c: Pos2, r: f32, col: Color32, t: f32) {
    let start = t * 6.0;
    let sweep = 2.6 + (t * 2.2).sin() * 1.4;
    let pts: Vec<Pos2> = (0..=20).map(|i| c + angle(start + i as f32 / 20.0 * sweep) * r).collect();
    p.add(Shape::line(pts, Stroke::new(2.0, col)));
}

pub fn check(p: &egui::Painter, c: Pos2, s: f32, col: Color32, w: f32) {
    p.add(Shape::line(vec![c + vec2(-s, 0.0), c + vec2(-s * 0.3, s * 0.7), c + vec2(s, -s * 0.7)], Stroke::new(w, col)));
}

pub fn trunc(s: &str, n: usize) -> String {
    if s.chars().count() > n {
        s.chars().take(n.saturating_sub(1)).collect::<String>() + "…"
    } else {
        s.to_string()
    }
}

/// Text cut to fit a width (measured, not guessed).
pub fn fit(p: &egui::Painter, s: &str, font: &FontId, w: f32) -> String {
    let width = |t: &str| p.layout_no_wrap(t.to_string(), font.clone(), Color32::WHITE).size().x;
    if width(s) <= w {
        return s.to_string();
    }
    let chars: Vec<char> = s.chars().collect();
    let (mut lo, mut hi) = (0, chars.len());
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        let t: String = chars[..mid].iter().collect::<String>() + "…";
        if width(&t) <= w { lo = mid } else { hi = mid - 1 }
    }
    chars[..lo].iter().collect::<String>() + "…"
}

pub fn avatar_color(s: &str) -> Color32 {
    let h = s.bytes().fold(5381u32, |a, b| a.wrapping_mul(33) ^ b as u32);
    let hue = (h % 360) as f32 / 360.0;
    egui::ecolor::Hsva::new(hue, 0.45, 0.75, 1.0).into()
}

/// A site's real icon on a soft plate (letter avatar until / unless it has one).
/// `fetch`: may ask the site for its icon (tiles and engines; never for tabs).
pub fn site_icon(ui: &Ui, r: Rect, url: &str, name: &str, fetch: bool, plate: bool) {
    let p = ui.painter();
    let tex = crate::icons::get(ui.ctx(), url, fetch);
    let rad = r.width() * 0.28;
    match tex {
        Some(t) => {
            if plate {
                // light plate: dark logos (GitHub, X…) stay visible on weep's dark UI
                p.rect_filled(r, rad, Color32::from_rgb(236, 236, 242));
                let inner = r.shrink(r.width() * 0.17);
                p.image(t.id(), inner, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
            } else {
                p.image(t.id(), r, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
            }
        }
        None => {
            let key = crate::ui::host_of(url);
            let col = avatar_color(if key.is_empty() { name } else { &key });
            if plate {
                p.rect_filled(r, rad, col);
            } else {
                p.circle_filled(r.center(), r.width() / 2.0, col);
            }
            let letter = name.chars().next().or_else(|| key.chars().next()).unwrap_or('?').to_uppercase().to_string();
            p.text(r.center(), Align2::CENTER_CENTER, letter, FontId::proportional(r.height() * 0.5), Color32::from_rgb(18, 18, 22));
        }
    }
}

// ───────────── widgets ─────────────

/// iOS-style animated switch. Returns true when flipped.
pub fn toggle(ui: &mut Ui, id: impl Hash + std::fmt::Debug, on: &mut bool) -> bool {
    let t = th();
    let (r, resp) = ui.allocate_exact_size(vec2(42.0, 24.0), Sense::click());
    let k = anim(ui.ctx(), (&id, "tg"), *on, 0.18);
    let hover = anim(ui.ctx(), (&id, "tgh"), resp.hovered(), 0.12);
    let off_col = Color32::from_rgb(58 + (hover * 14.0) as u8, 58 + (hover * 14.0) as u8, 68 + (hover * 14.0) as u8);
    ui.painter().rect_filled(r, 12.0, lerp_color(off_col, t.accent, k));
    ui.painter().rect_stroke(r, 12.0, Stroke::new(1.0, Color32::from_white_alpha((18.0 * (1.0 - k)) as u8)), StrokeKind::Inside);
    let x = r.min.x + 12.0 + k * (r.width() - 24.0);
    ui.painter().circle_filled(pos2(x, r.center().y + 1.0), 9.5, Color32::from_black_alpha(60));
    ui.painter().circle_filled(pos2(x, r.center().y), 9.0, Color32::WHITE);
    if resp.clicked() {
        *on = !*on;
        return true;
    }
    false
}

/// Rounded button; `primary` = filled with the accent.
pub fn button(ui: &mut Ui, label: &str, primary: bool) -> Response {
    let t = th();
    let font = FontId::proportional(14.0);
    let g = ui.painter().layout_no_wrap(label.to_string(), font.clone(), t.fg);
    let size = vec2(g.size().x + 32.0, 36.0);
    let (r, resp) = ui.allocate_exact_size(size, Sense::click());
    let h = anim(ui.ctx(), (r.min.x as i32, r.min.y as i32, label, "btn"), resp.hovered(), 0.15);
    let press = if resp.is_pointer_button_down_on() { 0.97 } else { 1.0 };
    let rr = Rect::from_center_size(r.center(), r.size() * press);
    if primary {
        ui.painter().rect_filled(rr, 18.0, lerp_color(t.accent, Color32::WHITE, h * 0.15));
        ui.painter().text(rr.center(), Align2::CENTER_CENTER, label, font, Color32::from_rgb(12, 12, 16));
    } else {
        ui.painter().rect_filled(rr, 18.0, Color32::from_white_alpha(12 + (h * 14.0) as u8));
        ui.painter().rect_stroke(rr, 18.0, Stroke::new(1.0, Color32::from_white_alpha(16)), StrokeKind::Inside);
        ui.painter().text(rr.center(), Align2::CENTER_CENTER, label, font, t.fg);
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Hover-highlighting icon button. `draw` gets the inner rect and a color.
pub fn icon_button(ui: &mut Ui, r: Rect, enabled: bool, draw: impl FnOnce(&egui::Painter, Rect, Color32)) -> Response {
    let t = th();
    let id = ui.id().with(("ib", r.min.x as i32, r.min.y as i32));
    let resp = ui.interact(r, id, if enabled { Sense::click() } else { Sense::hover() });
    let h = anim(ui.ctx(), id, enabled && resp.hovered(), 0.14);
    if h > 0.0 {
        let press = if resp.is_pointer_button_down_on() { 0.9 } else { 1.0 };
        ui.painter().rect_filled(Rect::from_center_size(r.center(), r.size() * (0.8 + 0.2 * h) * press), 9.0, Color32::from_white_alpha((16.0 * h) as u8));
    }
    let col = if enabled { lerp_color(t.fg.gamma_multiply(0.8), t.fg, h) } else { t.dim.gamma_multiply(0.45) };
    draw(ui.painter(), r.shrink(r.width() * 0.27), col);
    resp
}

/// Card behind a group of settings rows.
pub fn card(p: &egui::Painter, r: Rect) {
    p.rect_filled(r, 14.0, CARD);
    p.rect_stroke(r, 14.0, Stroke::new(1.0, Color32::from_white_alpha(12)), StrokeKind::Inside);
}

/// A selectable option card (wizard choices). Returns the response.
pub fn choice(ui: &mut Ui, r: Rect, id: impl Hash + std::fmt::Debug, selected: bool) -> Response {
    let t = th();
    let resp = ui.interact(r, egui::Id::new(&id), Sense::click());
    let h = anim(ui.ctx(), (&id, "h"), resp.hovered(), 0.15);
    let s = anim(ui.ctx(), (&id, "s"), selected, 0.2);
    let p = ui.painter();
    let lift = h * 2.0;
    let r = r.translate(vec2(0.0, -lift));
    if h > 0.0 {
        p.rect_filled(r.translate(vec2(0.0, 4.0)).expand(1.0), 16.0, Color32::from_black_alpha((50.0 * h) as u8));
    }
    p.rect_filled(r, 14.0, lerp_color(CARD, lerp_color(CARD, t.accent, 0.14), s.max(h * 0.3)));
    p.rect_stroke(r, 14.0, Stroke::new(1.0 + s, lerp_color(Color32::from_white_alpha(14), t.accent, s)), StrokeKind::Inside);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Small round tick in a card's corner when chosen.
pub fn tick_badge(p: &egui::Painter, c: Pos2, k: f32) {
    if k <= 0.01 {
        return;
    }
    let t = th();
    p.circle_filled(c, 9.0 * k, t.accent);
    check(p, c, 4.0 * k, Color32::from_rgb(12, 12, 16), 1.8);
}

/// Segmented control. Returns the picked index if it changed.
pub fn segmented(ui: &mut Ui, id: impl Hash + std::fmt::Debug, items: &[&str], cur: usize) -> Option<usize> {
    let t = th();
    let font = FontId::proportional(13.0);
    let ws: Vec<f32> = items.iter().map(|s| ui.painter().layout_no_wrap(s.to_string(), font.clone(), t.fg).size().x + 26.0).collect();
    let total: f32 = ws.iter().sum::<f32>() + 6.0;
    let (r, _) = ui.allocate_exact_size(vec2(total, 32.0), Sense::hover());
    let p = ui.painter().clone();
    p.rect_filled(r, 16.0, Color32::from_white_alpha(10));
    let mut x = r.min.x + 3.0;
    let mut xs = vec![];
    for w in &ws {
        xs.push(x);
        x += w;
    }
    let sel_x = glide(ui.ctx(), (&id, "segx"), xs[cur.min(xs.len() - 1)], 0.2);
    let sel_w = glide(ui.ctx(), (&id, "segw"), ws[cur.min(ws.len() - 1)], 0.2);
    p.rect_filled(Rect::from_min_size(pos2(sel_x, r.min.y + 3.0), vec2(sel_w, 26.0)), 13.0, t.accent.gamma_multiply(0.9));
    let mut out = None;
    for (i, s) in items.iter().enumerate() {
        let ir = Rect::from_min_size(pos2(xs[i], r.min.y), vec2(ws[i], 32.0));
        let resp = ui.interact(ir, egui::Id::new((&id, i)), Sense::click());
        let on = i == cur;
        p.text(ir.center(), Align2::CENTER_CENTER, *s, font.clone(), if on { Color32::from_rgb(12, 12, 16) } else if resp.hovered() { t.fg } else { t.dim });
        if resp.clicked() && !on {
            out = Some(i);
        }
    }
    out
}

/// Soft drifting blobs behind the new-tab page.
pub fn aurora(p: &egui::Painter, r: Rect, time: f32, accent: Color32, accent2: Color32) {
    let blobs = [(0.25, 0.30, 0.55, accent, 0.0), (0.75, 0.25, 0.50, accent2, 1.7), (0.55, 0.80, 0.60, lerp_color(accent, Color32::from_rgb(80, 120, 255), 0.5), 3.1)];
    for (bx, by, size, col, ph) in blobs {
        let c = pos2(r.min.x + r.width() * (bx + 0.06 * (time * 0.11 + ph).sin()), r.min.y + r.height() * (by + 0.05 * (time * 0.09 + ph * 1.3).cos()));
        let rad = r.width().max(r.height()) * size * 0.55;
        for i in 0..18 {
            let k = i as f32 / 18.0;
            p.circle_filled(c, rad * (1.0 - k), col.gamma_multiply(0.004 + 0.0035 * k));
        }
    }
}
