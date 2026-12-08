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
        if !self.placed.contains_key(&frame.output) {
            let q = self.pick();
            self.placed.insert(frame.output.clone(), Placed { quote: q, at: None, color: None });
        }
        let qi = self.placed[&frame.output].quote.min(self.quotes.len() - 1);
        let q = self.quotes[qi].clone();
        let size = (screen.y / 30.0).clamp(18.0, 34.0);
        let wrap = (screen.x * 0.42).max(260.0);
        let p = ui.painter();
        let body = p.layout(q.text.clone(), FontId::proportional(size), Color32::WHITE, wrap);
        let by = (!q.author.is_empty()).then(|| p.layout_no_wrap(format!("— {}", q.author), FontId::proportional(size * 0.6), Color32::WHITE));
        let w = body.size().x.max(by.as_ref().map(|g| g.size().x).unwrap_or(0.0));
        let h = body.size().y + by.as_ref().map(|g| g.size().y + size * 0.4).unwrap_or(0.0);
        // a random spot, clear of the bar (top) and the dock (bottom)
        let at = match self.placed[&frame.output].at {
            Some(a) => a,
            None => {
                let (fx, fy) = (self.rng.f(), self.rng.f());
                let x0 = 0.05;
                let x1 = (1.0 - 0.05 - w / screen.x).max(x0);
                let y0 = 70.0 / screen.y;
                let y1 = (1.0 - 130.0 / screen.y - h / screen.y).max(y0);
                let a = pos2(x0 + fx * (x1 - x0), y0 + fy * (y1 - y0));
                self.placed.get_mut(&frame.output).unwrap().at = Some(a);
                a
            }
        };
        let min = pos2(at.x * screen.x, at.y * screen.y);
        let color = match self.placed[&frame.output].color {
            Some(c) => c,
            None => {
                let frac = Rect::from_min_size(at, vec2(w / screen.x, h / screen.y));
                let avg = self.wall.lock().unwrap().img.as_ref().map(|img| sample(img, screen, frac));
                let avg = avg.unwrap_or_else(|| {
                    let b = theme().bg2;
                    [b.r(), b.g(), b.b()]
                });
                let c = against(avg);
                self.placed.get_mut(&frame.output).unwrap().color = Some(c);
                c
            }
        };
        let p = ui.painter();
        p.galley(min, body.clone(), color);
        if let Some(g) = by {
            p.galley(pos2(min.x + w - g.size().x, min.y + body.size().y + size * 0.4), g, color.gamma_multiply(0.8));
        }
        let _ = Align2::LEFT_TOP;
    }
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
        let right = sample(&img, vec2(1600.0, 800.0), Rect::from_min_max(pos2(0.7, 0.2), pos2(0.95, 0.4)));
        assert_eq!(left, [255, 0, 0]);
        assert_eq!(right, [0, 0, 255]);
    }
}
