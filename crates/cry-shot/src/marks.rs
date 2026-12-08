//! Annotations drawn on a screenshot, kept in image pixels and burnt in on save.

use image::{Rgba, RgbaImage};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tool {
    Select,
    Pen,
    Arrow,
    Box,
    Marker,
    Hide,
}

impl Tool {
    pub const ALL: [Tool; 6] = [Tool::Select, Tool::Pen, Tool::Arrow, Tool::Box, Tool::Marker, Tool::Hide];
    pub fn label(self) -> &'static str {
        match self {
            Tool::Select => "Select",
            Tool::Pen => "Pen",
            Tool::Arrow => "Arrow",
            Tool::Box => "Box",
            Tool::Marker => "Highlight",
            Tool::Hide => "Hide",
        }
    }
    pub fn key(self) -> &'static str {
        match self {
            Tool::Select => "V",
            Tool::Pen => "P",
            Tool::Arrow => "A",
            Tool::Box => "B",
            Tool::Marker => "M",
            Tool::Hide => "H",
        }
    }
}

pub const COLORS: [[u8; 3]; 6] = [[255, 77, 109], [255, 196, 0], [64, 220, 130], [70, 160, 255], [190, 110, 255], [245, 245, 245]];

#[derive(Clone, Debug)]
pub struct Mark {
    pub tool: Tool,
    pub color: [u8; 3],
    /// image pixels
    pub points: Vec<(f32, f32)>,
    pub width: f32,
}

impl Mark {
    pub fn first(&self) -> (f32, f32) {
        self.points[0]
    }
    pub fn last(&self) -> (f32, f32) {
        *self.points.last().unwrap()
    }
    /// The two lines of an arrow head at the end of (a → b).
    pub fn arrow_head(a: (f32, f32), b: (f32, f32), width: f32) -> [(f32, f32); 2] {
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let len = (dx * dx + dy * dy).sqrt().max(1.0);
        let (ux, uy) = (dx / len, dy / len);
        let size = (width * 4.5).min(len * 0.6).max(8.0);
        let back = (b.0 - ux * size, b.1 - uy * size);
        let (px, py) = (-uy * size * 0.55, ux * size * 0.55);
        [(back.0 + px, back.1 + py), (back.0 - px, back.1 - py)]
    }
}

fn blend(img: &mut RgbaImage, x: i32, y: i32, c: [u8; 3], a: f32) {
    if x < 0 || y < 0 || x >= img.width() as i32 || y >= img.height() as i32 {
        return;
    }
    let p = img.get_pixel_mut(x as u32, y as u32);
    for i in 0..3 {
        p.0[i] = (p.0[i] as f32 * (1.0 - a) + c[i] as f32 * a).round() as u8;
    }
    p.0[3] = 255;
}

/// A thick anti-aliased segment (distance field over its bounding box).
fn segment(img: &mut RgbaImage, a: (f32, f32), b: (f32, f32), w: f32, c: [u8; 3], alpha: f32, mask: &mut Option<Vec<f32>>) {
    let r = w / 2.0;
    let (x0, x1) = ((a.0.min(b.0) - r - 1.0).floor() as i32, (a.0.max(b.0) + r + 1.0).ceil() as i32);
    let (y0, y1) = ((a.1.min(b.1) - r - 1.0).floor() as i32, (a.1.max(b.1) + r + 1.0).ceil() as i32);
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let len2 = (dx * dx + dy * dy).max(1e-6);
    let iw = img.width() as i32;
    for y in y0.max(0)..=y1.min(img.height() as i32 - 1) {
        for x in x0.max(0)..=x1.min(iw - 1) {
            let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
            let t = (((px - a.0) * dx + (py - a.1) * dy) / len2).clamp(0.0, 1.0);
            let (cx, cy) = (a.0 + t * dx - px, a.1 + t * dy - py);
            let d = (cx * cx + cy * cy).sqrt();
            let cover = (r + 0.5 - d).clamp(0.0, 1.0);
            if cover <= 0.0 {
                continue;
            }
            match mask {
                // translucent strokes: each pixel takes the strongest coverage once
                Some(m) => {
                    let i = (y * iw + x) as usize;
                    m[i] = m[i].max(cover);
                }
                None => blend(img, x, y, c, cover * alpha),
            }
        }
    }
}

fn pixelate(img: &mut RgbaImage, a: (f32, f32), b: (f32, f32)) {
    let x0 = a.0.min(b.0).max(0.0) as u32;
    let y0 = a.1.min(b.1).max(0.0) as u32;
    let x1 = (a.0.max(b.0) as u32).min(img.width());
    let y1 = (a.1.max(b.1) as u32).min(img.height());
    let block = 14;
    let mut by = y0;
    while by < y1 {
        let mut bx = x0;
        while bx < x1 {
            let (ex, ey) = ((bx + block).min(x1), (by + block).min(y1));
            let mut sum = [0u32; 3];
            let n = ((ex - bx) * (ey - by)).max(1);
            for y in by..ey {
                for x in bx..ex {
                    let p = img.get_pixel(x, y).0;
                    for i in 0..3 {
                        sum[i] += p[i] as u32;
                    }
                }
            }
            let avg = Rgba([(sum[0] / n) as u8, (sum[1] / n) as u8, (sum[2] / n) as u8, 255]);
            for y in by..ey {
                for x in bx..ex {
                    img.put_pixel(x, y, avg);
                }
            }
            bx += block;
        }
        by += block;
    }
}

/// Burn the marks into the image (in image pixels).
pub fn render(img: &mut RgbaImage, marks: &[Mark]) {
    for m in marks {
        if m.points.is_empty() {
            continue;
        }
        let w = m.width;
        match m.tool {
            Tool::Select => {}
            Tool::Pen => {
                if m.points.len() == 1 {
                    segment(img, m.first(), m.first(), w, m.color, 1.0, &mut None);
                }
                for p in m.points.windows(2) {
                    segment(img, p[0], p[1], w, m.color, 1.0, &mut None);
                }
            }
            Tool::Marker => {
                let mut mask = Some(vec![0f32; (img.width() * img.height()) as usize]);
                for p in m.points.windows(2) {
                    segment(img, p[0], p[1], w * 4.0, m.color, 1.0, &mut mask);
                }
                if m.points.len() == 1 {
                    segment(img, m.first(), m.first(), w * 4.0, m.color, 1.0, &mut mask);
                }
                let mask = mask.unwrap();
                let iw = img.width();
                for (i, cover) in mask.iter().enumerate() {
                    if *cover > 0.0 {
                        blend(img, (i as u32 % iw) as i32, (i as u32 / iw) as i32, m.color, cover * 0.38);
                    }
                }
            }
            Tool::Arrow => {
                let (a, b) = (m.first(), m.last());
                segment(img, a, b, w, m.color, 1.0, &mut None);
                for h in Mark::arrow_head(a, b, w) {
                    segment(img, b, h, w, m.color, 1.0, &mut None);
                }
            }
            Tool::Box => {
                let (a, b) = (m.first(), m.last());
                let c = [(a.0, a.1), (b.0, a.1), (b.0, b.1), (a.0, b.1), (a.0, a.1)];
                for p in c.windows(2) {
                    segment(img, p[0], p[1], w, m.color, 1.0, &mut None);
                }
            }
            Tool::Hide => pixelate(img, m.first(), m.last()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn burn_in() {
        let mut img = RgbaImage::from_pixel(40, 40, Rgba([0, 0, 0, 255]));
        let m = Mark { tool: Tool::Pen, color: [255, 0, 0], points: vec![(5.0, 20.0), (35.0, 20.0)], width: 4.0 };
        render(&mut img, &[m]);
        assert_eq!(img.get_pixel(20, 20).0, [255, 0, 0, 255]);
        assert_eq!(img.get_pixel(20, 5).0, [0, 0, 0, 255]);
        // pixelate averages blocks
        let mut img = RgbaImage::from_fn(28, 14, |x, _| if x % 2 == 0 { Rgba([200, 200, 200, 255]) } else { Rgba([0, 0, 0, 255]) });
        render(&mut img, &[Mark { tool: Tool::Hide, color: [0; 3], points: vec![(0.0, 0.0), (28.0, 14.0)], width: 1.0 }]);
        assert_eq!(img.get_pixel(3, 3).0, [100, 100, 100, 255]);
    }
}
