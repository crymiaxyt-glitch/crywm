//! cry-dock — pinned + running apps, macOS-style magnification, auto-hide.
//! Config: ~/.config/crywm/dock.toml (live reload).
//!
//! left click: focus the app (again = next window) or launch it
//! middle click: open a new instance      right click: pin / unpin

use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use cry_common::{
    apps::{mtime, AppConfig, DockConfig},
    ipc::{Client, Event, Request, State, WinInfo},
};
use cry_shell::{
    desktop::{self, Entry, IconCache},
    egui::{self, pos2, vec2, Align2, Color32, FontId, Rect, Sense},
    style::{panel, theme},
    Anchor, App, Frame, Layer, Outputs, Spec, Waker,
};

struct Item {
    /// pin string or app_id
    key: String,
    entry: Option<Entry>,
    pinned: bool,
    windows: Vec<WinInfo>,
}

struct Dock {
    cfg: DockConfig,
    cfg_mtime: Option<std::time::SystemTime>,
    state: Arc<Mutex<State>>,
    entries: Vec<Entry>,
    icons: IconCache,
    last_check: Instant,
    /// monitor the pointer is over the dock on
    hovered: Option<String>,
    /// per monitor: stay visible until (after the pointer left)
    hide_at: std::collections::HashMap<String, Instant>,
    launching: Vec<(String, Instant)>,
    cycle: usize,
}

const PAD: f32 = 10.0;
const GAP: f32 = 8.0;
const LABEL_H: f32 = 34.0;

impl Dock {
    fn new(waker: Waker) -> Dock {
        let state = Arc::new(Mutex::new(State::default()));
        {
            let state = state.clone();
            Client::subscribe(move |ev| {
                if let Event::State(s) = ev {
                    *state.lock().unwrap() = s;
                    waker.wake();
                }
            });
        }
        Dock {
            cfg: DockConfig::load(),
            cfg_mtime: mtime(&DockConfig::path()),
            state,
            entries: desktop::entries(),
            icons: IconCache::default(),
            last_check: Instant::now(),
            hovered: None,
            hide_at: Default::default(),
            launching: vec![],
            cycle: 0,
        }
    }

    fn find_entry(&self, key: &str) -> Option<Entry> {
        self.entries
            .iter()
            .find(|e| e.id.eq_ignore_ascii_case(key))
            .or_else(|| self.entries.iter().find(|e| e.matches(key)))
            .cloned()
    }

    fn items(&self) -> Vec<Item> {
        let st = self.state.lock().unwrap();
        let mut items: Vec<Item> = self
            .cfg
            .pinned
            .iter()
            .map(|p| Item { key: p.clone(), entry: self.find_entry(p), pinned: true, windows: vec![] })
            .collect();
        if self.cfg.show_running {
            for w in &st.windows {
                let hit = items.iter_mut().find(|i| {
                    i.entry.as_ref().map_or(false, |e| e.matches(&w.app_id)) || i.key.eq_ignore_ascii_case(&w.app_id)
                });
                match hit {
                    Some(i) => i.windows.push(w.clone()),
                    None => items.push(Item { key: w.app_id.clone(), entry: self.find_entry(&w.app_id), pinned: false, windows: vec![w.clone()] }),
                }
            }
        }
        items
    }

    /// is the workspace on this monitor empty?
    fn empty_workspace(&self, output: &str) -> bool {
        let st = self.state.lock().unwrap();
        let ws = st.workspaces.iter().find(|w| w.visible && w.output == output);
        // older crywm without per-output info: use the focused workspace
        let ws = ws.or_else(|| st.workspaces.iter().find(|w| w.focused && w.output.is_empty()));
        ws.is_some_and(|w| w.windows == 0)
    }

    fn shown(&self, output: &str) -> bool {
        !self.cfg.autohide || self.hovered.as_deref() == Some(output) || self.hide_at.contains_key(output) || self.empty_workspace(output)
    }

    fn icon_px(&self) -> f32 {
        self.cfg.icon_size as f32
    }

    /// width of the dock body at rest
    fn body_w(&self, n: usize) -> f32 {
        let s = self.icon_px();
        PAD * 2.0 + n as f32 * s + n.saturating_sub(1) as f32 * GAP + 12.0
    }

    fn launch(&mut self, item: &Item) {
        match &item.entry {
            Some(e) => e.launch(),
            None => desktop::spawn(&item.key),
        }
        self.launching.push((item.key.clone(), Instant::now()));
    }
}

impl App for Dock {
    fn outputs(&self) -> Outputs {
        Outputs::All
    }

    fn spec(&self, output: &str) -> Spec {
        let n = self.items().len().max(1);
        let s = self.icon_px();
        let mag = self.cfg.magnify.max(1.0);
        let body_h = s + PAD * 2.0;
        let w = self.body_w(n) + s * (mag - 1.0) * 2.5 + 40.0;
        let h = if self.shown(output) { body_h + s * (mag - 1.0) + LABEL_H + 10.0 } else { 4.0 };
        let m = self.cfg.margin;
        Spec {
            namespace: "cry-dock".into(),
            layer: Layer::Top,
            anchor: Anchor::BOTTOM,
            size: (w.ceil() as u32, h.ceil() as u32),
            exclusive_zone: if self.cfg.reserve_space && !self.cfg.autohide { (body_h as i32) + m } else { 0 },
            margin: [0, 0, if self.shown(output) { m } else { 0 }, 0],
            ..Default::default()
        }
    }

    fn poll(&mut self) -> bool {
        if self.last_check.elapsed() > Duration::from_millis(800) {
            self.last_check = Instant::now();
            let m = mtime(&DockConfig::path());
            if m != self.cfg_mtime {
                self.cfg_mtime = m;
                self.cfg = DockConfig::load();
                self.entries = desktop::entries();
            }
        }
        let now = Instant::now();
        self.hide_at.retain(|_, t| now < *t);
        // stop bouncing once a window of that app shows up (or after 4s)
        let st = self.state.lock().unwrap().clone();
        let entries = &self.entries;
        self.launching.retain(|(k, t)| {
            let e = entries.iter().find(|e| e.id.eq_ignore_ascii_case(k) || e.matches(k));
            let up = st.windows.iter().any(|w| e.map_or(w.app_id.eq_ignore_ascii_case(k), |e| e.matches(&w.app_id)));
            !up && t.elapsed() < Duration::from_secs(4)
        });
        true
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut Frame) {
        let t = theme();
        let size = frame.size;
        let full = Rect::from_min_size(pos2(0.0, 0.0), size);
        let hover = ui.input(|i| i.pointer.hover_pos());
        let inside = hover.is_some();
        let out = frame.output.clone();
        if inside {
            self.hovered = Some(out.clone());
            self.hide_at.remove(&out);
        } else if self.hovered.as_deref() == Some(out.as_str()) {
            self.hovered = None;
            self.hide_at.insert(out.clone(), Instant::now() + Duration::from_millis(700));
        }
        if !self.shown(&out) {
            ui.ctx().animate_bool_with_time(ui.scope_id().with("show"), false, 0.0);
            frame.input_rects(vec![full]);
            return;
        }
        let items = self.items();
        let s = self.icon_px();
        let mag = self.cfg.magnify.max(1.0);
        // slide-in
        let show = ui.ctx().animate_bool_with_time(ui.scope_id().with("show"), true, 0.22);
        let drop = (1.0 - show) * (s + PAD * 3.0);

        // magnified sizes
        let mut sizes: Vec<f32> = vec![];
        let base_w = self.body_w(items.len());
        let base_x0 = full.center().x - base_w / 2.0 + PAD + 6.0;
        for (i, _) in items.iter().enumerate() {
            let cx = base_x0 + i as f32 * (s + GAP) + s / 2.0;
            let k = match hover {
                Some(p) if p.y > full.max.y - (s * mag + PAD * 3.0) => {
                    let d = (p.x - cx).abs() / (s * 2.2);
                    (1.0 - d * d).max(0.0)
                }
                _ => 0.0,
            };
            let target = s * (1.0 + (mag - 1.0) * k);
            sizes.push(ui.ctx().animate_value_with_time(ui.scope_id().with(("sz", i)), target, 0.08));
        }
        let sep = items.iter().position(|i| !i.pinned).filter(|&p| p > 0);
        let total: f32 = sizes.iter().sum::<f32>() + items.len().saturating_sub(1) as f32 * GAP + if sep.is_some() { 12.0 } else { 0.0 };
        let body_h = s + PAD * 2.0;
        let body = Rect::from_min_size(pos2(full.center().x - (total + PAD * 2.0) / 2.0, full.max.y - body_h + drop), vec2(total + PAD * 2.0, body_h));
        panel(ui.painter(), body, self.cfg.radius, self.cfg.opacity);
        frame.input_rects(vec![body.expand2(vec2(0.0, s * (mag - 1.0)))]);

        let mut x = body.min.x + PAD;
        let mut label: Option<(Pos, String)> = None;
        type Pos = egui::Pos2;
        let now = Instant::now();
        let mut pin_toggle: Option<(String, bool)> = None;
        let mut action: Option<(usize, u8)> = None;
        for (i, item) in items.iter().enumerate() {
            if Some(i) == sep {
                ui.painter().line_segment(
                    [pos2(x + 2.0, body.min.y + PAD + 4.0), pos2(x + 2.0, body.max.y - PAD - 4.0)],
                    egui::Stroke::new(1.0, Color32::from_white_alpha(40)),
                );
                x += 12.0;
            }
            let sz = sizes[i];
            // bounce while launching
            let bounce = self
                .launching
                .iter()
                .find(|(k, _)| *k == item.key)
                .map(|(_, t0)| {
                    let ph = now.duration_since(*t0).as_secs_f32() * 3.2;
                    (ph * std::f32::consts::PI).sin().abs() * s * 0.35
                })
                .unwrap_or(0.0);
            let rect = Rect::from_min_size(pos2(x, body.max.y - PAD - sz - bounce), vec2(sz, sz));
            let resp = ui.interact(rect, ui.scope_id().with(("it", i)), Sense::click());
            let name = item.entry.as_ref().map(|e| e.name.clone()).unwrap_or_else(|| item.key.clone());
            let icon_name = item.entry.as_ref().map(|e| e.icon.clone()).filter(|i| !i.is_empty()).unwrap_or_else(|| item.key.clone());
            let px = (s * mag * 1.5).min(256.0) as u32;
            match self.icons.get(ui.ctx(), &icon_name, px) {
                Some(tex) => {
                    ui.painter().image(tex.id(), rect, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
                }
                None => desktop::letter_tile(ui.painter(), rect.shrink(sz * 0.04), &name),
            }
            // running indicator
            if !item.windows.is_empty() {
                let focused = item.windows.iter().any(|w| w.focused);
                let y = body.max.y - 4.5;
                if focused {
                    let r = Rect::from_center_size(pos2(rect.center().x, y), vec2(14.0, 3.5));
                    ui.painter().rect_filled(r, 2.0, t.accent);
                } else {
                    for k in 0..item.windows.len().min(3) {
                        let off = (k as f32 - (item.windows.len().min(3) - 1) as f32 / 2.0) * 6.0;
                        ui.painter().circle_filled(pos2(rect.center().x + off, y), 1.8, t.fg.gamma_multiply(0.8));
                    }
                }
            }
            if resp.hovered() {
                label = Some((pos2(rect.center().x, rect.min.y - 10.0), name));
            }
            if resp.clicked() {
                action = Some((i, 0));
            } else if resp.middle_clicked() {
                action = Some((i, 1));
            } else if resp.secondary_clicked() {
                pin_toggle = Some((item.key.clone(), item.pinned));
            }
            x += sz + GAP;
        }
        if let Some((p, name)) = label {
            let galley = ui.painter().layout_no_wrap(name, FontId::proportional(13.0), t.fg);
            let r = Rect::from_center_size(pos2(p.x, p.y - galley.size().y / 2.0 - 4.0), galley.size() + vec2(18.0, 10.0));
            let r = r.translate(vec2((full.min.x + 4.0 - r.min.x).max(0.0) + (full.max.x - 4.0 - r.max.x).min(0.0), 0.0));
            panel(ui.painter(), r, 8.0, 0.95);
            ui.painter().galley(r.center() - galley.size() / 2.0, galley, t.fg);
        }
        if let Some((i, kind)) = action {
            let item = &items[i];
            if kind == 1 || item.windows.is_empty() {
                self.launch(item);
            } else {
                // focus; clicking the focused app again cycles its windows
                let focused_idx = item.windows.iter().position(|w| w.focused);
                let target = match focused_idx {
                    Some(fi) => {
                        self.cycle = fi + 1;
                        &item.windows[(fi + 1) % item.windows.len()]
                    }
                    None => &item.windows[0],
                };
                let _ = Client::call(&Request::Focus { id: target.id });
            }
        }
        if let Some((key, pinned)) = pin_toggle {
            if pinned {
                self.cfg.pinned.retain(|p| *p != key);
            } else {
                let k = self.find_entry(&key).map(|e| e.id).unwrap_or(key);
                self.cfg.pinned.push(k);
            }
            let _ = self.cfg.save();
            self.cfg_mtime = mtime(&DockConfig::path());
        }
        if !self.launching.is_empty() || !self.hide_at.is_empty() {
            ui.ctx().request_repaint_after(Duration::from_millis(16));
        }
        let _ = Align2::CENTER_CENTER;
    }
}

fn main() {
    if std::env::args().any(|a| a == "--help" || a == "-h") {
        println!("cry-dock — crywm's dock. Config: {}", DockConfig::path().display());
        return;
    }
    if let Err(e) = cry_shell::run(Dock::new) {
        eprintln!("cry-dock: {e}");
        std::process::exit(1);
    }
}
