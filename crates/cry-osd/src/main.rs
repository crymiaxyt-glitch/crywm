//! cry-osd — volume / brightness pop-up.
//!
//!   cry-osd                         run the display daemon (crywm starts it)
//!   cry-osd volume +5|-5|40|mute|mic-mute
//!   cry-osd brightness +5|-5|40     change it and show the pop-up
//!
//! Config: ~/.config/crywm/osd.toml

use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use cry_common::{
    apps::{mtime, AppConfig, OsdConfig},
    ipc::{Client, Event, Request},
    sys,
};
use cry_shell::{
    egui::{self, pos2, vec2, Align2, Color32, FontId, Rect},
    icons::{self, Icon},
    style::{panel, theme},
    Anchor, App, Frame, Layer, Spec, Waker,
};

#[derive(Clone)]
struct Shown {
    kind: String,
    value: f32,
    muted: bool,
    at: Instant,
}

struct Osd {
    cfg: OsdConfig,
    cfg_mtime: Option<std::time::SystemTime>,
    current: Arc<Mutex<Option<Shown>>>,
    last_check: Instant,
}

const SHADOW: f32 = 14.0;

impl Osd {
    fn active(&self) -> Option<Shown> {
        let c = self.current.lock().unwrap().clone()?;
        (c.at.elapsed() < Duration::from_millis(self.cfg.timeout_ms as u64 + 250)).then_some(c)
    }
}

impl App for Osd {
    fn spec(&self, _: &str) -> Spec {
        let (anchor, margin) = match self.cfg.position.as_str() {
            "top" => (Anchor::TOP, [70, 0, 0, 0]),
            "center" => (Anchor::empty(), [0; 4]),
            _ => (Anchor::BOTTOM, [0, 0, 90, 0]),
        };
        Spec {
            namespace: "cry-osd".into(),
            layer: Layer::Overlay,
            anchor,
            size: (self.cfg.width + SHADOW as u32 * 2, 56 + SHADOW as u32 * 2),
            margin,
            visible: self.active().is_some(),
            ..Default::default()
        }
    }

    fn poll(&mut self) -> bool {
        if self.last_check.elapsed() > Duration::from_secs(1) {
            self.last_check = Instant::now();
            let m = mtime(&OsdConfig::path());
            if m != self.cfg_mtime {
                self.cfg_mtime = m;
                self.cfg = OsdConfig::load();
            }
        }
        true
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut Frame) {
        let Some(s) = self.active() else { return };
        let t = theme();
        let age = s.at.elapsed().as_secs_f32();
        let total = self.cfg.timeout_ms as f32 / 1000.0;
        // fade in fast, out at the end
        let alpha = (age / 0.12).min(1.0) * (1.0 - ((age - total) / 0.25).clamp(0.0, 1.0));
        let r = Rect::from_min_size(pos2(SHADOW, SHADOW), vec2(frame.size.x - SHADOW * 2.0, 56.0));
        panel(ui.painter(), r, 28.0, 0.92 * alpha);
        let icon = match s.kind.as_str() {
            "brightness" => Icon::Brightness,
            "mic" => Icon::Mic(s.muted),
            _ => Icon::Volume(s.value, s.muted),
        };
        let fg = t.fg.gamma_multiply(alpha);
        icons::draw(ui.painter(), Rect::from_center_size(pos2(r.min.x + 32.0, r.center().y), vec2(22.0, 22.0)), icon, fg);
        let track = Rect::from_min_max(pos2(r.min.x + 60.0, r.center().y - 3.0), pos2(r.max.x - 64.0, r.center().y + 3.0));
        ui.painter().rect_filled(track, 3.0, Color32::from_white_alpha((28.0 * alpha) as u8));
        let v = ui.ctx().animate_value_with_time(ui.scope_id().with("v"), s.value.clamp(0.0, 1.5), 0.12);
        let fill_w = track.width() * v.min(1.0);
        let col = if s.muted { t.dim } else { t.accent.lerp_to_gamma(t.accent2, v.min(1.0)) };
        ui.painter().rect_filled(Rect::from_min_size(track.min, vec2(fill_w, track.height())), 3.0, col.gamma_multiply(alpha));
        ui.painter().circle_filled(pos2(track.min.x + fill_w, track.center().y), 7.0, Color32::WHITE.gamma_multiply(alpha));
        let label = if s.muted { "muted".into() } else { format!("{:.0}", s.value * 100.0) };
        ui.painter().text(pos2(r.max.x - 26.0, r.center().y), Align2::CENTER_CENTER, label, FontId::proportional(15.0), fg);
        frame.input_rects(vec![]);
        ui.ctx().request_repaint_after(Duration::from_millis(16));
    }
}

fn cli(kind: &str, arg: &str) {
    let cfg = OsdConfig::load();
    let arg = if arg == "+" || arg == "up" {
        format!("+{}", cfg.step)
    } else if arg == "-" || arg == "down" {
        format!("-{}", cfg.step)
    } else {
        arg.to_string()
    };
    let (kind, value, muted) = match kind {
        "volume" => {
            sys::set_volume(&arg, cfg.overamplify);
            let v = sys::volume().unwrap_or_default();
            (if arg == "mic-mute" { "mic" } else { "volume" }, v.level, v.muted)
        }
        "brightness" => {
            sys::set_brightness(&arg);
            std::thread::sleep(Duration::from_millis(30));
            ("brightness", sys::brightness().unwrap_or(0.0), false)
        }
        _ => {
            eprintln!("usage: cry-osd volume|brightness <+5|-5|N|mute>");
            std::process::exit(2);
        }
    };
    let _ = Client::call(&Request::Osd { kind: kind.into(), value, muted });
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("volume") | Some("brightness") => {
            cli(&args[0], args.get(1).map(String::as_str).unwrap_or("+"));
            return;
        }
        Some("-h") | Some("--help") => {
            println!("cry-osd [volume|brightness <+5|-5|N|mute>]   config: {}", OsdConfig::path().display());
            return;
        }
        _ => {}
    }
    let res = cry_shell::run(|waker: Waker| {
        let current: Arc<Mutex<Option<Shown>>> = Arc::new(Mutex::new(None));
        let c2 = current.clone();
        Client::subscribe(move |ev| {
            if let Event::Osd { kind, value, muted } = ev {
                *c2.lock().unwrap() = Some(Shown { kind, value, muted, at: Instant::now() });
                waker.wake();
            }
        });
        Osd { cfg: OsdConfig::load(), cfg_mtime: mtime(&OsdConfig::path()), current, last_check: Instant::now() }
    });
    if let Err(e) = res {
        eprintln!("cry-osd: {e}");
        std::process::exit(1);
    }
}
