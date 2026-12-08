//! cry-hint — a banner at the top that walks through cry apps you haven't
//! configured yet: Configure (opens crywm-setup on that page) or Skip (keeps
//! the defaults). crywm starts it when needed; it exits when the list is done.

use std::time::{Duration, Instant};

use cry_common::{
    apps::{configured, write_defaults, COMPONENTS},
    config::Config,
};
use cry_shell::{
    desktop,
    egui::{self, pos2, vec2, Align2, Color32, FontId, Rect, Sense},
    style::{panel, theme},
    Anchor, App, Frame, Layer, Spec,
};

struct Hint {
    queue: Vec<(&'static str, &'static str, &'static str)>,
    done: bool,
    shown_at: Instant,
}

const W: f32 = 640.0;
const H: f32 = 64.0;
const SHADOW: f32 = 14.0;

fn setup_bin() -> String {
    std::env::current_exe()
        .ok()
        .map(|p| p.with_file_name("crywm-setup"))
        .filter(|p| p.is_file())
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|| "crywm-setup".into())
}

fn button(ui: &mut egui::Ui, r: Rect, label: &str, primary: bool) -> bool {
    let t = theme();
    let resp = ui.interact(r, ui.scope_id().with(label), Sense::click());
    let fill = if primary {
        if resp.hovered() { t.accent } else { t.accent.gamma_multiply(0.85) }
    } else if resp.hovered() {
        Color32::from_white_alpha(30)
    } else {
        Color32::from_white_alpha(14)
    };
    ui.painter().rect_filled(r, r.height() / 2.0, fill);
    ui.painter().text(r.center(), Align2::CENTER_CENTER, label, FontId::proportional(13.5), if primary { Color32::BLACK } else { t.fg });
    resp.clicked()
}

impl App for Hint {
    fn spec(&self, _: &str) -> Spec {
        let bar = Config::load().map(|c| c.components.bar).unwrap_or(false);
        Spec {
            namespace: "cry-hint".into(),
            layer: Layer::Overlay,
            anchor: Anchor::TOP,
            size: ((W + SHADOW * 2.0) as u32, (H + SHADOW * 2.0) as u32),
            margin: [if bar { 44 } else { 6 }, 0, 0, 0],
            ..Default::default()
        }
    }

    fn should_exit(&self) -> bool {
        self.done
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut Frame) {
        // drop anything that got configured meanwhile (e.g. saved in crywm-setup)
        self.queue.retain(|(n, _, _)| !configured(n));
        let Some(&(name, title, desc)) = self.queue.first() else {
            self.done = true;
            return;
        };
        let t = theme();
        let k = (self.shown_at.elapsed().as_secs_f32() / 0.3).min(1.0);
        let ease = 1.0 - (1.0 - k).powi(3);
        let card = Rect::from_min_size(pos2(SHADOW, SHADOW - (1.0 - ease) * 30.0), vec2(W, H));
        panel(ui.painter(), card, 18.0, 0.96 * ease);
        frame.input_rects(vec![card]);
        // accent dot
        ui.painter().circle_filled(pos2(card.min.x + 24.0, card.center().y), 5.0, t.accent);
        ui.painter().text(pos2(card.min.x + 42.0, card.center().y - 10.0), Align2::LEFT_CENTER, format!("cry-{name} isn't set up yet"), FontId::proportional(15.0), t.fg);
        let more = self.queue.len() - 1;
        let sub = if more > 0 { format!("{title}: {desc}  ·  {more} more") } else { format!("{title}: {desc}") };
        ui.painter().text(pos2(card.min.x + 42.0, card.center().y + 11.0), Align2::LEFT_CENTER, sub, FontId::proportional(12.0), t.dim);

        let b2 = Rect::from_min_size(pos2(card.max.x - 16.0 - 104.0, card.center().y - 16.0), vec2(104.0, 32.0));
        let b1 = Rect::from_min_size(pos2(b2.min.x - 10.0 - 70.0, b2.min.y), vec2(70.0, 32.0));
        if button(ui, b1, "Skip", false) {
            let _ = write_defaults(name);
            self.queue.remove(0);
            self.shown_at = Instant::now();
        }
        if button(ui, b2, "Configure", true) {
            desktop::spawn(&format!("{} --page {name}", setup_bin()));
            self.queue.remove(0);
            self.shown_at = Instant::now();
        }
        if self.queue.len() > 1 {
            let r = Rect::from_min_size(pos2(b1.min.x - 80.0, b1.min.y), vec2(72.0, 32.0));
            let resp = ui.interact(r, ui.scope_id().with("skipall"), Sense::click());
            ui.painter().text(r.center(), Align2::CENTER_CENTER, "skip all", FontId::proportional(12.0), if resp.hovered() { t.fg } else { t.dim });
            if resp.clicked() {
                for (n, _, _) in self.queue.drain(..) {
                    let _ = write_defaults(n);
                }
            }
        }
        ui.ctx().request_repaint_after(Duration::from_millis(if k < 1.0 { 16 } else { 1000 }));
    }
}

fn main() {
    let cfg = Config::load().unwrap_or_default();
    let queue: Vec<_> = COMPONENTS.iter().copied().filter(|(n, _, _)| cfg.components.get(n) && !configured(n)).collect();
    if queue.is_empty() {
        return;
    }
    if let Err(e) = cry_shell::run(|_| Hint { queue, done: false, shown_at: Instant::now() }) {
        eprintln!("cry-hint: {e}");
        std::process::exit(1);
    }
}
