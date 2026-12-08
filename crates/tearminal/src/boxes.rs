//! Box-drawing, block, braille and powerline characters drawn as shapes, so
//! they fill the whole cell and connect perfectly at any line height (font
//! glyphs leave gaps when the line height is taller than the font).

use egui::{epaint::PathShape, Color32, Painter, Pos2, Rect, Stroke, Vec2};

/// (up, down, left, right): 0 none, 1 light, 2 heavy, 3 double
fn lines(c: char) -> Option<[u8; 4]> {
    Some(match c {
        '─' => [0, 0, 1, 1],
        '━' => [0, 0, 2, 2],
        '│' => [1, 1, 0, 0],
        '┃' => [2, 2, 0, 0],
        '┌' => [0, 1, 0, 1],
        '┐' => [0, 1, 1, 0],
        '└' => [1, 0, 0, 1],
        '┘' => [1, 0, 1, 0],
        '├' => [1, 1, 0, 1],
        '┤' => [1, 1, 1, 0],
        '┬' => [0, 1, 1, 1],
        '┴' => [1, 0, 1, 1],
        '┼' => [1, 1, 1, 1],
        '┏' => [0, 2, 0, 2],
        '┓' => [0, 2, 2, 0],
        '┗' => [2, 0, 0, 2],
        '┛' => [2, 0, 2, 0],
        '┣' => [2, 2, 0, 2],
        '┫' => [2, 2, 2, 0],
        '┳' => [0, 2, 2, 2],
        '┻' => [2, 0, 2, 2],
        '╋' => [2, 2, 2, 2],
        '═' => [0, 0, 3, 3],
        '║' => [3, 3, 0, 0],
        '╔' => [0, 3, 0, 3],
        '╗' => [0, 3, 3, 0],
        '╚' => [3, 0, 0, 3],
        '╝' => [3, 0, 3, 0],
        '╠' => [3, 3, 0, 3],
        '╣' => [3, 3, 3, 0],
        '╦' => [0, 3, 3, 3],
        '╩' => [3, 0, 3, 3],
        '╬' => [3, 3, 3, 3],
        '╴' => [0, 0, 1, 0],
        '╵' => [1, 0, 0, 0],
        '╶' => [0, 0, 0, 1],
        '╷' => [0, 1, 0, 0],
        '╸' => [0, 0, 2, 0],
        '╹' => [2, 0, 0, 0],
        '╺' => [0, 0, 0, 2],
        '╻' => [0, 2, 0, 0],
        _ => return None,
    })
}

/// Draw `c` into the cell `r`. Returns false if it isn't one of ours.
pub fn draw(p: &Painter, r: Rect, c: char, col: Color32) -> bool {
    let light = (r.width() / 8.0).round().max(1.0);
    let heavy = light * 2.0;
    let cx = (r.center().x - light / 2.0).round() + light / 2.0;
    let cy = (r.center().y - light / 2.0).round() + light / 2.0;
    let fill = |x0: f32, y0: f32, x1: f32, y1: f32| {
        p.rect_filled(Rect::from_min_max(Pos2::new(x0, y0), Pos2::new(x1, y1)), 0.0, col);
    };

    if let Some([u, d, l, rr]) = lines(c) {
        let w = |k: u8| if k == 2 { heavy } else { light };
        let gap = light * 1.5;
        // horizontal parts
        for (k, x0, x1) in [(l, r.left(), cx), (rr, cx, r.right())] {
            match k {
                0 => {}
                3 => {
                    fill(x0, cy - gap - light / 2.0, x1, cy - gap + light / 2.0);
                    fill(x0, cy + gap - light / 2.0, x1, cy + gap + light / 2.0);
                }
                _ => {
                    let h = w(k);
                    let ext = if u.max(d) > 0 { w(u.max(d)) / 2.0 } else { 0.0 };
                    let (a, b) = if x0 < cx { (x0, x1 + ext) } else { (x0 - ext, x1) };
                    fill(a, cy - h / 2.0, b, cy + h / 2.0);
                }
            }
        }
        for (k, y0, y1) in [(u, r.top(), cy), (d, cy, r.bottom())] {
            match k {
                0 => {}
                3 => {
                    fill(cx - gap - light / 2.0, y0, cx - gap + light / 2.0, y1);
                    fill(cx + gap - light / 2.0, y0, cx + gap + light / 2.0, y1);
                }
                _ => {
                    let h = w(k);
                    let ext = if l.max(rr) > 0 { w(l.max(rr)) / 2.0 } else { 0.0 };
                    let (a, b) = if y0 < cy { (y0, y1 + ext) } else { (y0 - ext, y1) };
                    fill(cx - h / 2.0, a, cx + h / 2.0, b);
                }
            }
        }
        return true;
    }

    let (x0, y0, x1, y1) = (r.left(), r.top(), r.right(), r.bottom());
    let (w, h) = (r.width(), r.height());
    let s = Stroke::new(light, col);
    match c {
        // rounded corners: quarter circles
        '╭' | '╮' | '╯' | '╰' => {
            let rad = (w / 2.0).min(h / 2.0);
            let (sx, sy, a0) = match c {
                '╭' => (1.0, 1.0, std::f32::consts::PI),
                '╮' => (-1.0, 1.0, 1.5 * std::f32::consts::PI),
                '╯' => (-1.0, -1.0, 0.0),
                _ => (1.0, -1.0, 0.5 * std::f32::consts::PI),
            };
            let center = Pos2::new(cx + sx * rad, cy + sy * rad);
            let pts: Vec<Pos2> = (0..=12).map(|i| a0 + i as f32 / 12.0 * std::f32::consts::FRAC_PI_2).map(|a| center + Vec2::new(a.cos(), a.sin()) * rad).collect();
            p.add(PathShape::line(pts, s));
            // straight bits to the cell edges
            if sy > 0.0 {
                fill(cx - light / 2.0, cy + rad, cx + light / 2.0, y1);
            } else {
                fill(cx - light / 2.0, y0, cx + light / 2.0, cy - rad);
            }
            if sx > 0.0 {
                fill(cx + rad, cy - light / 2.0, x1, cy + light / 2.0);
            } else {
                fill(x0, cy - light / 2.0, cx - rad, cy + light / 2.0);
            }
        }
        // dashed lines
        '┄' | '┅' | '┈' | '┉' | '╌' | '╍' => {
            let n = match c {
                '╌' | '╍' => 2,
                '┄' | '┅' => 3,
                _ => 4,
            };
            let t = if matches!(c, '┅' | '┉' | '╍') { heavy } else { light };
            let seg = w / n as f32;
            for i in 0..n {
                let a = x0 + i as f32 * seg;
                fill(a, cy - t / 2.0, a + seg * 0.6, cy + t / 2.0);
            }
        }
        '┆' | '┇' | '┊' | '┋' | '╎' | '╏' => {
            let n = match c {
                '╎' | '╏' => 2,
                '┆' | '┇' => 3,
                _ => 4,
            };
            let t = if matches!(c, '┇' | '┋' | '╏') { heavy } else { light };
            let seg = h / n as f32;
            for i in 0..n {
                let a = y0 + i as f32 * seg;
                fill(cx - t / 2.0, a, cx + t / 2.0, a + seg * 0.6);
            }
        }
        // blocks
        '█' => fill(x0, y0, x1, y1),
        '▀' => fill(x0, y0, x1, y0 + h / 2.0),
        '▔' => fill(x0, y0, x1, y0 + h / 8.0),
        '▕' => fill(x1 - w / 8.0, y0, x1, y1),
        '▐' => fill(x0 + w / 2.0, y0, x1, y1),
        '\u{2581}'..='\u{2587}' => {
            let k = (c as u32 - 0x2580) as f32;
            fill(x0, y1 - h * k / 8.0, x1, y1);
        }
        '\u{2588}'..='\u{258f}' => {
            let k = (0x2590 - c as u32) as f32;
            fill(x0, y0, x0 + w * k / 8.0, y1);
        }
        '░' | '▒' | '▓' => {
            let a = match c {
                '░' => 0.25,
                '▒' => 0.5,
                _ => 0.75,
            };
            p.rect_filled(r, 0.0, col.gamma_multiply(a));
        }
        // quadrants
        '▖' | '▗' | '▘' | '▙' | '▚' | '▛' | '▜' | '▝' | '▞' | '▟' => {
            // bits: top-left, top-right, bottom-left, bottom-right
            let q: [bool; 4] = match c {
                '▖' => [false, false, true, false],
                '▗' => [false, false, false, true],
                '▘' => [true, false, false, false],
                '▙' => [true, false, true, true],
                '▚' => [true, false, false, true],
                '▛' => [true, true, true, false],
                '▜' => [true, true, false, true],
                '▝' => [false, true, false, false],
                '▞' => [false, true, true, false],
                _ => [false, true, true, true],
            };
            let (mx, my) = (x0 + w / 2.0, y0 + h / 2.0);
            if q[0] {
                fill(x0, y0, mx, my);
            }
            if q[1] {
                fill(mx, y0, x1, my);
            }
            if q[2] {
                fill(x0, my, mx, y1);
            }
            if q[3] {
                fill(mx, my, x1, y1);
            }
        }
        // braille (btop / gping graphs)
        '\u{2801}'..='\u{28ff}' => {
            let bits = c as u32 - 0x2800;
            // dot n → (column, row)
            const POS: [(f32, f32); 8] = [(0.0, 0.0), (0.0, 1.0), (0.0, 2.0), (1.0, 0.0), (1.0, 1.0), (1.0, 2.0), (0.0, 3.0), (1.0, 3.0)];
            let dw = (w / 4.0).max(1.0);
            let dh = (h / 8.0).max(1.0);
            for (i, (cxp, cyp)) in POS.iter().enumerate() {
                if bits & (1 << i) != 0 {
                    let x = x0 + w * (0.25 + cxp * 0.5) - dw / 2.0;
                    let y = y0 + h * (0.125 + cyp * 0.25) - dh / 2.0;
                    p.rect_filled(Rect::from_min_size(Pos2::new(x, y), Vec2::new(dw, dh)), dw / 2.0, col);
                }
            }
        }
        '\u{2800}' => {}
        // powerline
        '\u{e0b0}' => {
            p.add(PathShape::convex_polygon(vec![Pos2::new(x0, y0), Pos2::new(x1, cy), Pos2::new(x0, y1)], col, Stroke::NONE));
        }
        '\u{e0b2}' => {
            p.add(PathShape::convex_polygon(vec![Pos2::new(x1, y0), Pos2::new(x1, y1), Pos2::new(x0, cy)], col, Stroke::NONE));
        }
        '\u{e0b1}' => {
            p.add(PathShape::line(vec![Pos2::new(x0, y0), Pos2::new(x1, cy), Pos2::new(x0, y1)], s));
        }
        '\u{e0b3}' => {
            p.add(PathShape::line(vec![Pos2::new(x1, y0), Pos2::new(x0, cy), Pos2::new(x1, y1)], s));
        }
        '\u{e0b4}' | '\u{e0b6}' => {
            // half circles
            let right = c == '\u{e0b4}';
            let n = 16;
            let pts: Vec<Pos2> = (0..=n)
                .map(|i| -std::f32::consts::FRAC_PI_2 + i as f32 / n as f32 * std::f32::consts::PI)
                .map(|a| if right { Pos2::new(x0 + a.cos() * w, cy + a.sin() * h / 2.0) } else { Pos2::new(x1 - a.cos() * w, cy + a.sin() * h / 2.0) })
                .collect();
            p.add(PathShape::convex_polygon(pts, col, Stroke::NONE));
        }
        _ => return false,
    }
    true
}

/// Is `c` drawn by [`draw`]? (cheap pre-check)
pub fn handles(c: char) -> bool {
    matches!(c, '\u{2500}'..='\u{259f}' | '\u{2800}'..='\u{28ff}' | '\u{e0b0}'..='\u{e0b6}')
}
