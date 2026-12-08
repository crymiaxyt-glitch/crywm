//! cry-power — the power menu (mod+shift+e).
//! Keys: ←/→ + Enter, or the underlined letter. Esc / click outside closes.
//! Config: ~/.config/crywm/power.toml

use std::time::{Duration, Instant};

use cry_common::{
    apps::{AppConfig, PowerConfig},
    ipc::Client,
};
use cry_shell::{
    desktop,
    egui::{self, pos2, vec2, Align2, Color32, FontId, Key, Rect, Sense, Stroke},
    icons::{self, Icon},
    style::{panel, theme},
    Anchor, App, Frame, KeyboardInteractivity, Layer, Spec,
};

#[derive(Clone, Copy, PartialEq)]
enum Act {
    Lock,
    Suspend,
    Hibernate,
    Logout,
    Reboot,
    Poweroff,
}

impl Act {
    fn label(self) -> &'static str {
        match self {
            Act::Lock => "Lock",
            Act::Suspend => "Sleep",
            Act::Hibernate => "Hibernate",
            Act::Logout => "Log out",
            Act::Reboot => "Restart",
            Act::Poweroff => "Shut down",
        }
    }
    fn key(self) -> Key {
        match self {
            Act::Lock => Key::L,
            Act::Suspend => Key::S,
            Act::Hibernate => Key::H,
            Act::Logout => Key::E,
            Act::Reboot => Key::R,
            Act::Poweroff => Key::P,
        }
    }
    fn icon(self) -> Icon {
        match self {
            Act::Lock => Icon::Lock,
            Act::Suspend | Act::Hibernate => Icon::Moon,
            Act::Logout => Icon::Logout,
            Act::Reboot => Icon::Restart,
            Act::Poweroff => Icon::Power,
        }
    }
    fn risky(self) -> bool {
        matches!(self, Act::Logout | Act::Reboot | Act::Poweroff)
    }
}

struct Power {
    cfg: PowerConfig,
    acts: Vec<Act>,
    sel: usize,
    armed: Option<(Act, Instant)>,
    done: bool,
    opened: Instant,
}

impl Power {
    fn run(&mut self, a: Act) {
        if self.cfg.confirm && a.risky() && self.armed.map(|x| x.0) != Some(a) {
            self.armed = Some((a, Instant::now()));
            return;
        }
        match a {
            Act::Lock => desktop::spawn(&self.cfg.lock_cmd),
            Act::Suspend => desktop::spawn("loginctl suspend"),
            Act::Hibernate => desktop::spawn("loginctl hibernate"),
            Act::Logout => Client::action("quit"),
            Act::Reboot => desktop::spawn("loginctl reboot"),
            Act::Poweroff => desktop::spawn("loginctl poweroff"),
        }
        self.done = true;
    }
}

impl App for Power {
    fn spec(&self, _: &str) -> Spec {
        Spec {
            namespace: "cry-power".into(),
            layer: Layer::Overlay,
            anchor: Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT,
            size: (0, 0),
            exclusive_zone: -1,
            keyboard: KeyboardInteractivity::Exclusive,
            ..Default::default()
        }
    }

    fn should_exit(&self) -> bool {
        self.done
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut Frame) {
        let t = theme();
        let full = Rect::from_min_size(pos2(0.0, 0.0), frame.size);
        let appear = (self.opened.elapsed().as_secs_f32() / 0.18).min(1.0);
        let ease = 1.0 - (1.0 - appear).powi(3);
        ui.painter().rect_filled(full, 0.0, Color32::from_black_alpha((150.0 * ease) as u8));
        if self.armed.is_some_and(|(_, at)| at.elapsed() > Duration::from_secs(4)) {
            self.armed = None;
        }

        let n = self.acts.len();
        let keys: Vec<(Act, bool)> = self.acts.iter().map(|a| (*a, ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, a.key())))).collect();
        let (left, right, enter, esc) = ui.input_mut(|i| {
            (
                i.consume_key(egui::Modifiers::NONE, Key::ArrowLeft) || i.consume_key(egui::Modifiers::SHIFT, Key::Tab),
                i.consume_key(egui::Modifiers::NONE, Key::ArrowRight) || i.consume_key(egui::Modifiers::NONE, Key::Tab),
                i.consume_key(egui::Modifiers::NONE, Key::Enter) || i.consume_key(egui::Modifiers::NONE, Key::Space),
                i.consume_key(egui::Modifiers::NONE, Key::Escape),
            )
        });
        if esc {
            if self.armed.is_some() {
                self.armed = None;
            } else {
                self.done = true;
                return;
            }
        }
        if left {
            self.sel = (self.sel + n - 1) % n;
        }
        if right {
            self.sel = (self.sel + 1) % n;
        }
        if let Some((a, _)) = keys.iter().find(|(_, hit)| *hit) {
            self.sel = self.acts.iter().position(|x| x == a).unwrap_or(0);
            self.run(*a);
            return;
        }
        if enter {
            let a = self.acts[self.sel];
            self.run(a);
            return;
        }

        let bw = 120.0;
        let gap = 18.0;
        let total = n as f32 * bw + (n - 1) as f32 * gap;
        let card = Rect::from_center_size(full.center() + vec2(0.0, (1.0 - ease) * 20.0), vec2(total + 60.0, bw + 110.0));
        panel(ui.painter(), card, 28.0, 0.95 * ease);
        let user = std::env::var("USER").unwrap_or_default();
        ui.painter().text(pos2(card.center().x, card.min.y + 34.0), Align2::CENTER_CENTER, format!("Goodbye, {user}?"), FontId::proportional(18.0), t.fg.gamma_multiply(ease));

        let mut clicked = None;
        for (i, a) in self.acts.iter().enumerate() {
            let r = Rect::from_min_size(pos2(card.min.x + 30.0 + i as f32 * (bw + gap), card.min.y + 62.0), vec2(bw, bw));
            let resp = ui.interact(r, ui.scope_id().with(("act", i)), Sense::click());
            if resp.hovered() && ui.input(|i| i.pointer.delta().length() > 0.0) {
                self.sel = i;
            }
            let sel = i == self.sel;
            let armed = self.armed.is_some_and(|(x, _)| x == *a);
            let danger = Color32::from_rgb(255, 92, 110);
            let col = if armed { danger } else if sel { t.accent } else { t.fg };
            let circle = r.center() - vec2(0.0, 14.0);
            let rad = if sel { 36.0 } else { 33.0 };
            ui.painter().circle_filled(circle, rad, if sel { col.gamma_multiply(0.18) } else { Color32::from_white_alpha(10) });
            if sel {
                ui.painter().circle_stroke(circle, rad, Stroke::new(1.5, col));
            }
            icons::draw(ui.painter(), Rect::from_center_size(circle, vec2(28.0, 28.0)), a.icon(), col);
            let label = if armed { "again to confirm" } else { a.label() };
            ui.painter().text(pos2(r.center().x, r.max.y - 8.0), Align2::CENTER_CENTER, label, FontId::proportional(if armed { 12.0 } else { 14.0 }), col);
            if resp.clicked() {
                clicked = Some(*a);
            }
        }
        if let Some(a) = clicked {
            self.run(a);
            return;
        }
        ui.painter().text(
            pos2(card.center().x, card.max.y - 16.0),
            Align2::CENTER_CENTER,
            "L lock · S sleep · E log out · R restart · P shut down · Esc cancel",
            FontId::proportional(11.5),
            t.dim.gamma_multiply(ease),
        );
        if ui.input(|i| i.pointer.any_click()) && ui.input(|i| i.pointer.interact_pos()).is_some_and(|p| !card.contains(p)) {
            self.done = true;
        }
        ui.ctx().request_repaint_after(Duration::from_millis(if appear < 1.0 { 16 } else { 500 }));
    }
}

fn main() {
    if std::env::args().any(|a| a == "--help" || a == "-h") {
        println!("cry-power — power menu. Config: {}", PowerConfig::path().display());
        return;
    }
    let res = cry_shell::run(|_| {
        let cfg = PowerConfig::load();
        let mut acts = vec![];
        if !cfg.lock_cmd.trim().is_empty() {
            acts.push(Act::Lock);
        }
        if cfg.show_suspend {
            acts.push(Act::Suspend);
        }
        if cfg.show_hibernate {
            acts.push(Act::Hibernate);
        }
        acts.extend([Act::Logout, Act::Reboot, Act::Poweroff]);
        let sel = acts.iter().position(|a| *a == Act::Logout).unwrap_or(0);
        Power { cfg, acts, sel, armed: None, done: false, opened: Instant::now() }
    });
    if let Err(e) = res {
        eprintln!("cry-power: {e}");
        std::process::exit(1);
    }
}
