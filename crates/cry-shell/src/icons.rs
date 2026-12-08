//! Crisp vector icons drawn with the egui painter — no icon font needed,
//! they scale with the bar and take the theme colors.

use egui::{pos2, vec2, Color32, Painter, Pos2, Rect, Shape, Stroke};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Icon {
    /// 0..=1 strength, None = disconnected
    Wifi(Option<f32>),
    Ethernet,
    /// level 0..=1, charging
    Battery(f32, bool),
    /// level 0..=1, muted
    Volume(f32, bool),
    Mic(bool),
    Brightness,
    Bell(bool),
    Power,
    Cpu,
    Memory,
    Temp,
    Grid,
    Lock,
    Logout,
    Restart,
    Moon,
    Search,
    Close,
    Layout(&'static str),
}

fn arc(c: Pos2, r: f32, from: f32, to: f32, n: usize) -> Vec<Pos2> {
    (0..=n)
        .map(|i| {
            let a = from + (to - from) * i as f32 / n as f32;
            pos2(c.x + r * a.cos(), c.y + r * a.sin())
        })
        .collect()
}

/// Outline of circle (c1,r1) minus circle (c2,r2).
fn crescent(c1: Pos2, r1: f32, c2: Pos2, r2: f32) -> Vec<Pos2> {
    use std::f32::consts::TAU;
    let n = 72;
    let run = |c: Pos2, r: f32, keep: &dyn Fn(Pos2) -> bool| -> Vec<Pos2> {
        let pts: Vec<(Pos2, bool)> = (0..n)
            .map(|i| {
                let a = TAU * i as f32 / n as f32;
                let q = pos2(c.x + r * a.cos(), c.y + r * a.sin());
                (q, keep(q))
            })
            .collect();
        // start right after a false→true transition so the run is contiguous
        let start = (0..n).find(|&i| pts[i].1 && !pts[(i + n - 1) % n].1).unwrap_or(0);
        (0..n).map(|k| pts[(start + k) % n]).take_while(|x| x.1).map(|x| x.0).collect()
    };
    let outer = run(c1, r1, &|q| q.distance(c2) > r2);
    let mut inner = run(c2, r2, &|q| q.distance(c1) < r1);
    if let (Some(last), Some(first)) = (outer.last(), inner.first()) {
        if inner.last().is_some_and(|l| l.distance(*last) < first.distance(*last)) {
            inner.reverse();
        }
    }
    outer.into_iter().chain(inner).collect()
}

/// Draw `icon` centered in `rect` (square-ish), stroke width scales with size.
pub fn draw(p: &Painter, rect: Rect, icon: Icon, color: Color32) {
    let s = rect.width().min(rect.height());
    let c = rect.center();
    let w = (s / 11.0).max(1.3);
    let st = Stroke::new(w, color);
    let u = s / 16.0; // unit: icon is designed on a 16x16 grid
    let at = |x: f32, y: f32| pos2(c.x + (x - 8.0) * u, c.y + (y - 8.0) * u);
    use std::f32::consts::PI;
    match icon {
        Icon::Wifi(level) => {
            let base = at(8.0, 13.0);
            let lv = level.unwrap_or(0.0);
            for (i, r) in [3.5f32, 7.0, 10.5].iter().enumerate() {
                let on = level.is_some() && lv >= i as f32 / 3.0;
                let col = if on { color } else { color.gamma_multiply(0.3) };
                p.add(Shape::line(arc(base, r * u, -PI * 0.75, -PI * 0.25, 16), Stroke::new(w, col)));
            }
            p.circle_filled(base, w * 0.9, color);
            if level.is_none() {
                p.line_segment([at(3.0, 3.0), at(13.0, 13.0)], st);
            }
        }
        Icon::Ethernet => {
            p.rect_stroke(Rect::from_min_max(at(4.0, 2.5), at(12.0, 8.5)), 1.5 * u, st, egui::StrokeKind::Middle);
            p.line_segment([at(8.0, 8.5), at(8.0, 11.0)], st);
            p.line_segment([at(3.0, 11.0), at(13.0, 11.0)], st);
            for x in [3.0, 8.0, 13.0] {
                p.line_segment([at(x, 11.0), at(x, 14.0)], st);
            }
        }
        Icon::Battery(level, charging) => {
            let body = Rect::from_min_max(at(1.5, 4.5), at(13.5, 11.5));
            p.rect_stroke(body, 2.0 * u, st, egui::StrokeKind::Middle);
            p.rect_filled(Rect::from_min_max(at(14.2, 6.5), at(15.5, 9.5)), u * 0.6, color);
            let inner = body.shrink(w * 1.4);
            let fill = if level < 0.15 && !charging { Color32::from_rgb(255, 90, 90) } else { color };
            let fw = inner.width() * level.clamp(0.0, 1.0);
            p.rect_filled(Rect::from_min_size(inner.min, vec2(fw, inner.height())), u, fill);
            if charging {
                let bolt = vec![at(8.6, 3.0), at(5.4, 8.4), at(7.8, 8.4), at(7.0, 13.0), at(10.6, 7.2), at(8.2, 7.2)];
                p.add(Shape::convex_polygon(bolt.clone(), Color32::BLACK, Stroke::NONE));
                p.add(Shape::closed_line(bolt, Stroke::new(w * 0.6, color)));
            }
        }
        Icon::Volume(level, muted) => {
            let spk = vec![at(1.5, 6.0), at(4.5, 6.0), at(8.5, 2.5), at(8.5, 13.5), at(4.5, 10.0), at(1.5, 10.0)];
            p.add(Shape::convex_polygon(spk, color, Stroke::NONE));
            if muted {
                p.line_segment([at(10.5, 5.5), at(15.0, 10.5)], st);
                p.line_segment([at(15.0, 5.5), at(10.5, 10.5)], st);
            } else {
                let o = at(8.5, 8.0);
                for (i, r) in [3.0f32, 5.5].iter().enumerate() {
                    let on = level > i as f32 * 0.5;
                    let col = if on { color } else { color.gamma_multiply(0.3) };
                    p.add(Shape::line(arc(o, r * u, -PI * 0.3, PI * 0.3, 10), Stroke::new(w, col)));
                }
            }
        }
        Icon::Mic(muted) => {
            p.rect_filled(Rect::from_min_max(at(6.0, 1.5), at(10.0, 9.5)), 2.0 * u, color);
            p.add(Shape::line(arc(at(8.0, 7.5), 4.5 * u, 0.0, PI, 12), st));
            p.line_segment([at(8.0, 12.0), at(8.0, 14.5)], st);
            if muted {
                p.line_segment([at(2.5, 2.0), at(13.5, 14.0)], Stroke::new(w, Color32::from_rgb(255, 90, 90)));
            }
        }
        Icon::Brightness => {
            p.circle_filled(c, 3.2 * u, color);
            for i in 0..8 {
                let a = i as f32 * PI / 4.0;
                let (sn, cs) = a.sin_cos();
                p.line_segment([pos2(c.x + cs * 5.0 * u, c.y + sn * 5.0 * u), pos2(c.x + cs * 7.0 * u, c.y + sn * 7.0 * u)], st);
            }
        }
        Icon::Bell(off) => {
            let mut pts = arc(at(8.0, 7.0), 4.5 * u, PI, 2.0 * PI, 14);
            pts.insert(0, at(3.5, 11.5));
            pts.push(at(12.5, 11.5));
            p.add(Shape::line(pts, st));
            p.line_segment([at(2.0, 11.5), at(14.0, 11.5)], st);
            p.circle_filled(at(8.0, 13.6), 1.3 * u, color);
            if off {
                p.line_segment([at(2.5, 2.0), at(13.5, 14.0)], st);
            }
        }
        Icon::Power => {
            p.add(Shape::line(arc(c, 6.0 * u, -PI * 0.3, PI * 1.3, 24), st));
            p.line_segment([at(8.0, 1.0), at(8.0, 7.5)], st);
        }
        Icon::Cpu => {
            let r = Rect::from_min_max(at(4.0, 4.0), at(12.0, 12.0));
            p.rect_stroke(r, 1.5 * u, st, egui::StrokeKind::Middle);
            p.rect_filled(r.shrink(2.6 * u), u * 0.5, color);
            for k in [6.0, 10.0] {
                p.line_segment([at(k, 1.5), at(k, 4.0)], st);
                p.line_segment([at(k, 12.0), at(k, 14.5)], st);
                p.line_segment([at(1.5, k), at(4.0, k)], st);
                p.line_segment([at(12.0, k), at(14.5, k)], st);
            }
        }
        Icon::Memory => {
            p.rect_stroke(Rect::from_min_max(at(1.5, 4.5), at(14.5, 10.5)), 1.2 * u, st, egui::StrokeKind::Middle);
            for x in [4.5, 8.0, 11.5] {
                p.rect_filled(Rect::from_center_size(at(x, 7.5), vec2(2.0 * u, 2.6 * u)), 0.0, color);
            }
            for x in [3.5, 6.0, 8.5, 11.0, 13.0] {
                p.line_segment([at(x, 10.5), at(x, 12.5)], st);
            }
        }
        Icon::Temp => {
            p.add(Shape::line(vec![at(6.5, 9.0), at(6.5, 3.0)], st));
            p.add(Shape::line(arc(at(8.0, 3.0), 1.5 * u, PI, 2.0 * PI, 8), st));
            p.line_segment([at(9.5, 3.0), at(9.5, 9.0)], st);
            p.circle_stroke(at(8.0, 11.5), 3.0 * u, st);
            p.circle_filled(at(8.0, 11.5), 1.6 * u, color);
        }
        Icon::Grid => {
            for (x, y) in [(4.5, 4.5), (11.5, 4.5), (4.5, 11.5), (11.5, 11.5)] {
                p.rect_filled(Rect::from_center_size(at(x, y), vec2(5.0 * u, 5.0 * u)), 1.5 * u, color);
            }
        }
        Icon::Lock => {
            p.rect_filled(Rect::from_min_max(at(3.0, 7.0), at(13.0, 14.5)), 2.0 * u, color);
            p.add(Shape::line(arc(at(8.0, 7.0), 3.5 * u, PI, 2.0 * PI, 12), st));
        }
        Icon::Logout => {
            p.add(Shape::line(vec![at(9.0, 2.0), at(3.0, 2.0), at(3.0, 14.0), at(9.0, 14.0)], st));
            p.line_segment([at(6.5, 8.0), at(14.5, 8.0)], st);
            p.add(Shape::line(vec![at(11.5, 5.0), at(14.5, 8.0), at(11.5, 11.0)], st));
        }
        Icon::Restart => {
            p.add(Shape::line(arc(c, 6.0 * u, -PI * 0.1, PI * 1.6, 24), st));
            let tip = pos2(c.x + 6.0 * u * (-PI * 0.1f32).cos(), c.y + 6.0 * u * (-PI * 0.1f32).sin());
            p.add(Shape::convex_polygon(vec![tip + vec2(-3.5 * u, -1.0 * u), tip + vec2(2.5 * u, -2.5 * u), tip + vec2(0.5 * u, 3.0 * u)], color, Stroke::NONE));
        }
        Icon::Moon => {
            p.add(Shape::closed_line(crescent(c, 6.5 * u, c + vec2(3.2 * u, -2.6 * u), 5.2 * u), st));
        }
        Icon::Search => {
            p.circle_stroke(at(7.0, 7.0), 4.5 * u, st);
            p.line_segment([at(10.3, 10.3), at(14.0, 14.0)], Stroke::new(w * 1.3, color));
        }
        Icon::Close => {
            p.line_segment([at(4.0, 4.0), at(12.0, 12.0)], st);
            p.line_segment([at(12.0, 4.0), at(4.0, 12.0)], st);
        }
        Icon::Layout(name) => {
            let r = Rect::from_min_max(at(1.5, 2.5), at(14.5, 13.5));
            let g = 1.2 * u;
            let f = |a: Pos2, b: Pos2| {
                p.rect_filled(Rect::from_min_max(a, b), u, color);
            };
            match name {
                "monocle" => {
                    f(r.min, r.max);
                }
                "grid" => {
                    let m = r.center();
                    f(r.min, m - vec2(g, g) / 2.0);
                    f(pos2(m.x + g / 2.0, r.min.y), pos2(r.max.x, m.y - g / 2.0));
                    f(pos2(r.min.x, m.y + g / 2.0), pos2(m.x - g / 2.0, r.max.y));
                    f(m + vec2(g, g) / 2.0, r.max);
                }
                "dwindle" => {
                    let mx = r.center().x;
                    f(r.min, pos2(mx - g / 2.0, r.max.y));
                    let my = r.center().y;
                    f(pos2(mx + g / 2.0, r.min.y), pos2(r.max.x, my - g / 2.0));
                    let qx = (mx + r.max.x) / 2.0;
                    f(pos2(mx + g / 2.0, my + g / 2.0), pos2(qx - g / 2.0, r.max.y));
                    f(pos2(qx + g / 2.0, my + g / 2.0), r.max);
                }
                "center" => {
                    let a = r.min.x + r.width() * 0.25;
                    let b = r.min.x + r.width() * 0.75;
                    f(pos2(r.min.x, r.min.y), pos2(a - g / 2.0, r.max.y));
                    f(pos2(a + g / 2.0, r.min.y), pos2(b - g / 2.0, r.max.y));
                    f(pos2(b + g / 2.0, r.min.y), r.max);
                }
                "float" => {
                    p.rect_stroke(Rect::from_min_max(at(1.5, 2.5), at(10.0, 9.5)), u, st, egui::StrokeKind::Middle);
                    f(at(6.0, 6.5), at(14.5, 13.5));
                }
                _ => {
                    let mx = r.min.x + r.width() * 0.55;
                    f(r.min, pos2(mx - g / 2.0, r.max.y));
                    let my = r.center().y;
                    f(pos2(mx + g / 2.0, r.min.y), pos2(r.max.x, my - g / 2.0));
                    f(pos2(mx + g / 2.0, my + g / 2.0), r.max);
                }
            }
        }
    }
}

/// Allocate a clickable icon of `size` and draw it; brightens on hover.
pub fn button(ui: &mut egui::Ui, icon: Icon, size: f32, color: Color32) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(size, size), egui::Sense::click());
    let col = if resp.hovered() { Color32::WHITE } else { color };
    if resp.hovered() {
        ui.painter().rect_filled(rect.expand(4.0), 8.0, Color32::from_white_alpha(14));
    }
    draw(ui.painter(), rect, icon, col);
    resp
}
