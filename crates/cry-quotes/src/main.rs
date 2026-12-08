//! cry-quotes — a quote on each monitor, sitting on the wallpaper (below your
//! windows, clicks go straight through). Every monitor gets a different quote in
//! a random spot, coloured the opposite of the wallpaper right behind it. New
//! quotes and spots when the wallpaper changes and every 30 minutes.
//!
//! Your own quotes: ~/.config/crywm/quotes.txt, one per line, "text — author"
//! (the author part is optional; lines starting with # are skipped).

use cry_shell::{
    egui::{self, pos2, vec2, Align2, Color32, FontId, Rect},
    style::theme,
    Anchor, App, Frame, KeyboardInteractivity, Layer, Outputs, Spec,
};
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime},
};

/// The quotes crywm ships with (from people who said yes).
const BUILT_IN: &[(&str, &str)] = &[
    ("you cannot harm if you have not been harmed", "Gustav"),
    (".-.. --- ... - / -.-. .- ..- ... .", "celxty"),
];

const EVERY: Duration = Duration::from_secs(30 * 60);

#[derive(Debug, Clone, PartialEq)]
pub struct Quote {
    pub text: String,
    pub author: String,
}

pub fn parse(s: &str) -> Vec<Quote> {
    s.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(|l| {
            // "text — author", "text -- author" or "text - author" (spaced dash)
            for sep in [" — ", " -- ", " - "] {
                if let Some((t, a)) = l.rsplit_once(sep) {
                    if !t.trim().is_empty() && !a.trim().is_empty() && a.len() < 40 {
                        return Quote { text: t.trim().trim_matches('"').into(), author: a.trim().into() };
                    }
                }
            }
            Quote { text: l.trim_matches('"').into(), author: String::new() }
        })
        .collect()
}

fn quotes_path() -> PathBuf {
    cry_common::config::config_path().with_file_name("quotes.txt")
}

fn load_quotes() -> Vec<Quote> {
    let own = std::fs::read_to_string(quotes_path()).map(|s| parse(&s)).unwrap_or_default();
    if own.is_empty() {
        BUILT_IN.iter().map(|(t, a)| Quote { text: (*t).into(), author: (*a).into() }).collect()
    } else {
        own
    }
}

/// tiny xorshift: no rand crate for a few numbers
struct Rng(u64);
impl Rng {
    fn new(seed: u64) -> Rng {
        Rng(seed | 1)
    }
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn f(&mut self) -> f32 {
        (self.next() % 10_000) as f32 / 10_000.0
    }
}

/// Opposite colour of `avg`, pushed to black or white if that alone wouldn't
/// stand out (a mid-grey's opposite is mid-grey).
pub fn against(avg: [u8; 3]) -> Color32 {
    let lum = |c: [u8; 3]| (0.2126 * c[0] as f32 + 0.7152 * c[1] as f32 + 0.0722 * c[2] as f32) / 255.0;
    let inv = [255 - avg[0], 255 - avg[1], 255 - avg[2]];
    let (la, li) = (lum(avg), lum(inv));
    if (la - li).abs() >= 0.35 {
        Color32::from_rgb(inv[0], inv[1], inv[2])
    } else if la < 0.5 {
        // dark-ish background: a light tint of the opposite colour
        let m = |v: u8| (v as f32 * 0.35 + 255.0 * 0.65) as u8;
        Color32::from_rgb(m(inv[0]), m(inv[1]), m(inv[2]))
    } else {
        let m = |v: u8| (v as f32 * 0.35) as u8;
        Color32::from_rgb(m(inv[0]), m(inv[1]), m(inv[2]))
    }
}

/// The wallpaper, small, for colour sampling.
#[derive(Default)]
struct Wall {
    path: Option<PathBuf>,
    mtime: Option<SystemTime>,
    img: Option<image::RgbImage>,
}

/// Average colour of `frac` (fractions of the screen) on a wallpaper that was
/// scaled to fill a `screen`-sized monitor (centre crop, like crywm does).
fn sample(img: &image::RgbImage, screen: egui::Vec2, frac: Rect) -> [u8; 3] {
    let (iw, ih) = (img.width() as f32, img.height() as f32);
    let s = (screen.x / iw).max(screen.y / ih);
    let (cw, ch) = (screen.x / s, screen.y / s);
    let (ox, oy) = ((iw - cw) / 2.0, (ih - ch) / 2.0);
    let x0 = (ox + frac.min.x * cw).clamp(0.0, iw - 1.0) as u32;
    let x1 = (ox + frac.max.x * cw).clamp(x0 as f32 + 1.0, iw) as u32;
    let y0 = (oy + frac.min.y * ch).clamp(0.0, ih - 1.0) as u32;
    let y1 = (oy + frac.max.y * ch).clamp(y0 as f32 + 1.0, ih) as u32;
    let (mut r, mut g, mut b, mut n) = (0u64, 0u64, 0u64, 0u64);
    for y in (y0..y1).step_by(2) {
        for x in (x0..x1).step_by(2) {
            let p = img.get_pixel(x, y);
            r += p[0] as u64;
            g += p[1] as u64;
            b += p[2] as u64;
            n += 1;
        }
    }
    let n = n.max(1);
    [(r / n) as u8, (g / n) as u8, (b / n) as u8]
}

/// Average colour and how busy (luminance spread, 0..~0.5) a patch is.
fn stats(img: &image::RgbImage, screen: egui::Vec2, frac: Rect) -> ([u8; 3], f32) {
    let avg = sample(img, screen, frac);
    let (iw, ih) = (img.width() as f32, img.height() as f32);
    let s = (screen.x / iw).max(screen.y / ih);
    let (cw, ch) = (screen.x / s, screen.y / s);
    let (ox, oy) = ((iw - cw) / 2.0, (ih - ch) / 2.0);
    let x0 = (ox + frac.min.x * cw).clamp(0.0, iw - 1.0) as u32;
    let x1 = (ox + frac.max.x * cw).clamp(x0 as f32 + 1.0, iw) as u32;
    let y0 = (oy + frac.min.y * ch).clamp(0.0, ih - 1.0) as u32;
    let y1 = (oy + frac.max.y * ch).clamp(y0 as f32 + 1.0, ih) as u32;
    let (mut sum, mut sq, mut n) = (0f32, 0f32, 0f32);
    for y in (y0..y1).step_by(2) {
        for x in (x0..x1).step_by(2) {
            let p = img.get_pixel(x, y);
            let l = (0.2126 * p[0] as f32 + 0.7152 * p[1] as f32 + 0.0722 * p[2] as f32) / 255.0;
            sum += l;
            sq += l * l;
            n += 1.0;
        }
    }
    let n = n.max(1.0);
    let mean = sum / n;
    (avg, (sq / n - mean * mean).max(0.0).sqrt())
}

struct Placed {
    quote: usize,
    /// top-left as a fraction of the screen; None until measured
    at: Option<egui::Pos2>,
    color: Option<Color32>,
}

struct Quotes {
    quotes: Vec<Quote>,
    quotes_mtime: Option<SystemTime>,
    placed: HashMap<String, Placed>,
    wall: Arc<Mutex<Wall>>,
    wall_seen: Option<PathBuf>,
    shuffled: Instant,
    rng: Rng,
}

impl Quotes {
    fn reshuffle(&mut self) {
        self.placed.clear();
        self.shuffled = Instant::now();
    }

    /// Pick a quote no other monitor shows, if there are enough.
    fn pick(&mut self) -> usize {
        let used: Vec<usize> = self.placed.values().map(|p| p.quote).collect();
        let n = self.quotes.len().max(1);
        let free: Vec<usize> = (0..n).filter(|i| !used.contains(i)).collect();
        if free.is_empty() {
            (self.rng.next() % n as u64) as usize
        } else {
            free[(self.rng.next() % free.len() as u64) as usize]
        }
    }
}

/// Reads the wallpaper crywm shows (it writes the path to a note) in the
/// background whenever it changes.
fn watch_wallpaper(wall: Arc<Mutex<Wall>>, waker: cry_shell::Waker) {
    std::thread::spawn(move || loop {
        let note = cry_common::ipc::wallpaper_note();
        let path = std::fs::read_to_string(&note).ok().map(|s| PathBuf::from(s.trim())).filter(|p| p.is_file());
        let mtime = path.as_ref().and_then(|p| p.metadata().ok()?.modified().ok());
        let changed = {
            let w = wall.lock().unwrap();
            w.path != path || w.mtime != mtime
        };
        if changed {
            let img = path.as_ref().and_then(|p| image::open(p).ok()).map(|i| i.thumbnail(640, 640).to_rgb8());
            let mut w = wall.lock().unwrap();
            w.path = path;
            w.mtime = mtime;
            w.img = img;
            drop(w);
            waker.wake();
        }
        std::thread::sleep(Duration::from_secs(2));
    });
}

impl App for Quotes {
    fn outputs(&self) -> Outputs {
        Outputs::All
    }

    fn spec(&self, _output: &str) -> Spec {
        Spec {
            namespace: "cry-quotes".into(),
            layer: Layer::Bottom,
            anchor: Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT,
            size: (0, 0),
            exclusive_zone: -1,
            keyboard: KeyboardInteractivity::None,
            ..Default::default()
        }
    }

    fn poll(&mut self) -> bool {
        let mut redraw = false;
        let qm = quotes_path().metadata().ok().and_then(|m| m.modified().ok());
        if qm != self.quotes_mtime {
            self.quotes_mtime = qm;
            self.quotes = load_quotes();
            self.reshuffle();
            redraw = true;
        }
        let wp = self.wall.lock().unwrap().path.clone();
        if wp != self.wall_seen {
            self.wall_seen = wp;
            self.reshuffle();
            redraw = true;
        }
        if self.shuffled.elapsed() >= EVERY {
            self.reshuffle();
            redraw = true;
        }
        redraw
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut Frame) {
        // clicks go to whatever is below
        frame.input_rects(vec![]);
        let screen = frame.size;
        if self.quotes.is_empty() || screen.x < 200.0 {
            return;
        }
        let ctx = ui.ctx().clone();
        let fam = quote_font(&ctx);
        if !self.placed.contains_key(&frame.output) {
            let q = self.pick();
            self.placed.insert(frame.output.clone(), Placed { quote: q, at: None, color: None });
        }
        let qi = self.placed[&frame.output].quote.min(self.quotes.len() - 1);
        let q = self.quotes[qi].clone();
        let size = (screen.y / 24.0).clamp(22.0, 46.0);
        let max_w = (screen.x * 0.36).max(280.0);
        let p = ui.painter();
        // morse and other symbol-only quotes look right in monospace
        let symbols = !q.text.chars().any(char::is_alphanumeric);
        let body_font = if symbols { FontId::monospace(size * 0.8) } else { FontId::new(size, fam.clone()) };
        let body = balanced(p, &q.text, body_font, max_w);
        let by = (!q.author.is_empty()).then(|| {
            let mut job = egui::text::LayoutJob::default();
            job.append(
                &q.author.to_uppercase(),
                0.0,
                egui::TextFormat { font_id: FontId::proportional((size * 0.38).max(11.0)), color: Color32::PLACEHOLDER, extra_letter_spacing: size * 0.08, ..Default::default() },
            );
            p.layout_job(job)
        });
        let gap = size * 0.7;
        let w = body.size().x.max(by.as_ref().map(|g| g.size().x + gap * 1.6).unwrap_or(0.0));
        let h = body.size().y + by.as_ref().map(|g| g.size().y + gap).unwrap_or(0.0);
        // the calmest of a few random spots (so the text isn't on a busy patch),
        // clear of the bar (top) and the dock (bottom)
        if self.placed[&frame.output].at.is_none() {
            let wall = self.wall.lock().unwrap();
            let x0 = 0.06;
            let x1 = (1.0 - 0.06 - w / screen.x).max(x0);
            let y0 = 80.0 / screen.y;
            let y1 = (1.0 - 140.0 / screen.y - h / screen.y).max(y0);
            let mut spots: Vec<(f32, egui::Pos2, [u8; 3])> = (0..28)
                .map(|_| {
                    let a = pos2(x0 + self.rng.f() * (x1 - x0), y0 + self.rng.f() * (y1 - y0));
                    let frac = Rect::from_min_size(a, vec2(w / screen.x, h / screen.y));
                    match wall.img.as_ref() {
                        Some(img) => {
                            let (avg, busy) = stats(img, screen, frac);
                            (busy, a, avg)
                        }
                        None => {
                            let b = theme().bg2;
                            (0.0, a, [b.r(), b.g(), b.b()])
                        }
                    }
                })
                .collect();
            spots.sort_by(|a, b| a.0.total_cmp(&b.0));
            // one of the three calmest, so it still moves around
            let (_, at, avg) = spots[(self.rng.next() % 3) as usize];
            drop(wall);
            let pl = self.placed.get_mut(&frame.output).unwrap();
            pl.at = Some(at);
            pl.color = Some(against(avg));
            if std::env::var_os("CRY_QUOTES_DEBUG").is_some() {
                eprintln!("cry-quotes: {} at {at:?} avg {avg:?} -> {:?} (wall {:?})", frame.output, pl.color, self.wall.lock().unwrap().path);
            }
        }
        let pl = &self.placed[&frame.output];
        let (at, color) = (pl.at.unwrap(), pl.color.unwrap());
        let min = pos2(at.x * screen.x, at.y * screen.y).round();
        // a soft shadow in the other direction keeps it readable on any patch
        let light = color.r() as u32 + color.g() as u32 + color.b() as u32 > 380;
        let shade = if light { Color32::from_black_alpha(9) } else { Color32::from_white_alpha(7) };
        // a soft glow: faint copies on two rings, reads as a blur, not an outline
        let glow: Vec<egui::Vec2> = (0..16).map(|i| {
            let a = i as f32 / 8.0 * std::f32::consts::PI;
            let r = if i % 2 == 0 { size * 0.06 } else { size * 0.12 };
            vec2(a.cos() * r, a.sin() * r + size * 0.03)
        }).collect();
        let p = ui.painter();
        // a big faint opening mark
        let mark = p.layout_no_wrap("\u{201C}".into(), FontId::new(size * 2.6, fam.clone()), color.gamma_multiply(0.28));
        p.galley(min - vec2(size * 0.85, size * 0.9), mark, color);
        for o in &glow {
            p.galley(min + *o, body.clone(), shade);
        }
        p.galley(min, body.clone(), color);
        if let Some(g) = by {
            let y = min.y + body.size().y + gap;
            let x = min.x + w - g.size().x;
            let line_y = y + g.size().y / 2.0;
            p.line_segment([pos2(x - gap * 1.4, line_y), pos2(x - gap * 0.4, line_y)], egui::Stroke::new(1.5, color.gamma_multiply(0.7)));
            for o in &glow {
                p.galley(pos2(x, y) + *o * 0.5, g.clone(), shade);
            }
            p.galley(pos2(x, y), g, color.gamma_multiply(0.85));
        }
        let _ = Align2::LEFT_TOP;
    }
}

/// Lay out `text` at most `max_w` wide, but with lines as even as possible
/// (no lonely last word): the narrowest width that keeps the same line count.
fn balanced(p: &egui::Painter, text: &str, font: FontId, max_w: f32) -> Arc<egui::Galley> {
    let lay = |w: f32| {
        let mut job = egui::text::LayoutJob::simple(text.to_string(), font.clone(), Color32::PLACEHOLDER, w);
        job.wrap.break_anywhere = false;
        p.layout_job(job)
    };
    let full = lay(max_w);
    let rows = full.rows.len();
    if rows < 2 {
        return full;
    }
    let (mut lo, mut hi) = (max_w / rows as f32 * 0.8, max_w);
    for _ in 0..12 {
        let mid = (lo + hi) / 2.0;
        if lay(mid).rows.len() > rows { lo = mid } else { hi = mid }
    }
    lay(hi + 1.0)
}

/// A serif italic for the quote text if one is installed, else the normal font.
fn quote_font(ctx: &egui::Context) -> egui::FontFamily {
    let id = egui::Id::unique("quote-font");
    if let Some(f) = ctx.data(|d| d.get_temp::<Option<egui::FontFamily>>(id)) {
        return f.unwrap_or(egui::FontFamily::Proportional);
    }
    static FILE: std::sync::OnceLock<Option<Vec<u8>>> = std::sync::OnceLock::new();
    let bytes = FILE.get_or_init(|| {
        for pat in ["Noto Serif Display:light:italic", "Noto Serif:italic", "serif:italic"] {
            let out = std::process::Command::new("fc-match").args(["-f", "%{file}|%{style}", pat]).output().ok()?;
            let s = String::from_utf8_lossy(&out.stdout).to_string();
            let (file, style) = s.split_once('|').unwrap_or((&s, ""));
            if style.to_lowercase().contains("italic") {
                if let Ok(b) = std::fs::read(file) {
                    return Some(b);
                }
            }
        }
        None
    });
    let fam = bytes.as_ref().map(|b| {
        let mut defs = cry_shell::style::fonts();
        defs.font_data.insert("quote".into(), Arc::new(egui::FontData::from_owned(b.clone())));
        let mut list = vec!["quote".to_string()];
        list.extend(defs.families.get(&egui::FontFamily::Proportional).cloned().unwrap_or_default());
        let f = egui::FontFamily::Name("quote".into());
        defs.families.insert(f.clone(), list);
        ctx.set_fonts(defs);
        f
    });
    ctx.data_mut(|d| d.insert_temp(id, fam.clone()));
    // the new font is usable from the next frame
    ctx.request_repaint();
    if fam.is_some() {
        ctx.request_discard("quote font loaded");
    }
    egui::FontFamily::Proportional
}

fn main() {
    if std::env::args().any(|a| a == "-h" || a == "--help") {
        println!("{}", include_str!("main.rs").lines().take_while(|l| l.starts_with("//!")).map(|l| l.trim_start_matches("//!").strip_prefix(' ').unwrap_or("")).collect::<Vec<_>>().join("\n"));
        return;
    }
    let seed = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(7) ^ std::process::id() as u64;
    let res = cry_shell::run(move |waker| {
        let wall: Arc<Mutex<Wall>> = Default::default();
        watch_wallpaper(wall.clone(), waker);
        Quotes {
            quotes: load_quotes(),
            quotes_mtime: quotes_path().metadata().ok().and_then(|m| m.modified().ok()),
            placed: HashMap::new(),
            wall,
            wall_seen: None,
            shuffled: Instant::now(),
            rng: Rng::new(seed),
        }
    });
    if let Err(e) = res {
        eprintln!("cry-quotes: {e}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_quotes() {
        let q = parse("# mine\n\"be kind\" — me\nno author here\nwait - this - has dashes - Bob\n\n");
        assert_eq!(q[0], Quote { text: "be kind".into(), author: "me".into() });
        assert_eq!(q[1].author, "");
        assert_eq!(q[2], Quote { text: "wait - this - has dashes".into(), author: "Bob".into() });
    }

    #[test]
    fn colour_stands_out() {
        // black wallpaper -> light text, white -> dark, grey -> pushed away
        assert!(against([0, 0, 0]).r() > 200);
        assert!(against([255, 255, 255]).r() < 60);
        let c = against([128, 128, 128]);
        assert!(c.r() > 180 || c.r() < 60);
        // a blue sky gets a warm opposite
        let c = against([40, 90, 200]);
        assert!(c.r() > c.b());
    }

    #[test]
    fn sampling_follows_the_crop() {
        // left half red, right half blue; a wide screen crops nothing sideways
        let img = image::RgbImage::from_fn(200, 100, |x, _| if x < 100 { image::Rgb([255, 0, 0]) } else { image::Rgb([0, 0, 255]) });
        let left = sample(&img, vec2(1600.0, 800.0), Rect::from_min_max(pos2(0.05, 0.2), pos2(0.3, 0.4)));
        assert!(stats(&img, vec2(1600.0, 800.0), Rect::from_min_max(pos2(0.05, 0.2), pos2(0.3, 0.4))).1 < 0.05, "a flat patch is calm");
        let right = sample(&img, vec2(1600.0, 800.0), Rect::from_min_max(pos2(0.7, 0.2), pos2(0.95, 0.4)));
        assert_eq!(left, [255, 0, 0]);
        assert_eq!(right, [0, 0, 255]);
    }
}
