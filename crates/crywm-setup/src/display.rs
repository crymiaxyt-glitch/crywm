//! Settings → System → Display: arrange monitors, pick resolution / refresh
//! rate, primary monitor, turn monitors on and off.
//!
//! Edits go into a draft; nothing touches the screen until Apply. After Apply
//! a 15 s "Keep these settings?" countdown reverts automatically, in case the
//! new mode leaves a monitor black.

use std::time::{Duration, Instant};

use cry_common::{
    config::MonitorCfg,
    ipc::{Client, Event, ModeInfo, OutputInfo, Request},
};
use eframe::egui::{self, Align2, Color32, FontId, Pos2, Rect, RichText, Sense, Stroke, StrokeKind, Vec2};

use crate::{row, section, Setup};

const KEEP_SECS: u64 = 15;

#[derive(Default)]
pub struct Display {
    pub outputs: Vec<OutputInfo>,
    pub draft: Vec<MonitorCfg>,
    /// the draft as last loaded/applied (draft != base → unsaved changes)
    base: Vec<MonitorCfg>,
    pub selected: usize,
    error: Option<String>,
    fetched: Option<Instant>,
    /// (config before Apply, when Apply happened)
    confirm: Option<(Vec<MonitorCfg>, Instant)>,
    /// while dragging: (monitor, exact position, frozen view)
    drag: Option<(usize, [f32; 2], View)>,
}

#[derive(Clone, Copy)]
struct View {
    scale: f32,
    /// screen position of layout (0,0)
    origin: Pos2,
}

fn fetch() -> Result<Vec<OutputInfo>, String> {
    match Client::call(&Request::Outputs) {
        Ok(Event::Outputs { outputs }) => Ok(outputs),
        Ok(Event::Error { message }) => Err(message),
        Ok(_) => Err("crywm sent an unexpected reply (restart crywm after updating)".into()),
        Err(_) => Err("crywm isn't reachable. Open Settings from inside crywm to arrange monitors.".into()),
    }
}

impl Display {
    /// the 15 s are up without "Keep"
    fn revert_due(&self) -> bool {
        self.confirm.as_ref().is_some_and(|(_, at)| at.elapsed() >= Duration::from_secs(KEEP_SECS))
    }

    /// End the countdown: returns the monitors config to restore. The draft is
    /// reset to what it was before Apply, and crywm is re-read shortly after.
    fn take_revert(&mut self) -> Option<Vec<MonitorCfg>> {
        let (prev, _) = self.confirm.take()?;
        for d in &mut self.draft {
            if let Some(p) = prev.iter().find(|p| p.name == d.name) {
                *d = p.clone();
            }
        }
        self.base = self.draft.clone();
        // re-read what crywm actually shows once it has reloaded
        self.fetched = Some(Instant::now() - Duration::from_millis(2300));
        Some(prev)
    }

    fn size_of(&self, i: usize) -> (i32, i32) {
        let d = &self.draft[i];
        if let Some((w, h, _)) = cry_common::config::parse_mode(&d.mode) {
            return (w, h);
        }
        self.outputs
            .get(i)
            .and_then(|o| o.current.or_else(|| o.modes.iter().find(|m| m.preferred).copied()).or_else(|| o.modes.first().copied()))
            .map(|m| (m.w, m.h))
            .unwrap_or((1920, 1080))
    }

    fn rect_of(&self, i: usize) -> [i32; 4] {
        let p = self.draft[i].position.unwrap_or([0, 0]);
        // on the desktop a scaled monitor takes its size divided by the scale
        let (w, h) = self.size_of(i);
        let k = if self.draft[i].scale >= 0.5 { self.draft[i].scale } else { 1.0 };
        let (w, h) = ((w as f64 / k).round() as i32, (h as f64 / k).round() as i32);
        [p[0], p[1], w, h]
    }

    fn on(&self) -> Vec<usize> {
        (0..self.draft.len()).filter(|i| self.draft[*i].enabled).collect()
    }

    fn reload(&mut self, cfg_monitors: &[MonitorCfg]) {
        match fetch() {
            Ok(outs) => {
                self.error = None;
                self.draft = outs
                    .iter()
                    .map(|o| {
                        let cfg = cfg_monitors.iter().find(|m| m.name == o.name);
                        MonitorCfg {
                            name: o.name.clone(),
                            enabled: o.enabled,
                            mode: o
                                .current
                                .map(|m| m.label())
                                .or_else(|| cfg.map(|c| c.mode.clone()))
                                .unwrap_or_default(),
                            position: if o.enabled { Some(o.position) } else { cfg.and_then(|c| c.position) },
                            primary: o.primary,
                            scale: cfg.map(|c| c.scale).unwrap_or(1.0),
                        }
                    })
                    .collect();
                self.base = self.draft.clone();
                self.outputs = outs;
                self.selected = self.selected.min(self.outputs.len().saturating_sub(1));
            }
            Err(e) => self.error = Some(e),
        }
        self.fetched = Some(Instant::now());
    }

    /// Move monitor `i` flush against the closest edge of another monitor,
    /// never overlapping; then shift everything so the layout starts at 0,0.
    fn snap(&mut self, i: usize) {
        let me = self.rect_of(i);
        let others: Vec<[i32; 4]> = self.on().into_iter().filter(|j| *j != i).map(|j| self.rect_of(j)).collect();
        if others.is_empty() {
            self.draft[i].position = Some([0, 0]);
            self.normalize();
            return;
        }
        let [x, y, w, h] = me;
        let overlaps = |a: [i32; 4], b: [i32; 4]| a[0] < b[0] + b[2] && b[0] < a[0] + a[2] && a[1] < b[1] + b[3] && b[1] < a[1] + a[3];
        // align to an edge if close (so tops / bottoms line up easily)
        let align = |v: i32, lo: i32, hi: i32, len: i32, olen: i32| -> i32 {
            let v = v.clamp(lo - len + 1, hi - 1);
            let snap = (len.min(olen) / 12).max(40);
            for target in [lo, hi - len, lo + (olen - len) / 2] {
                if (v - target).abs() < snap {
                    return target;
                }
            }
            v
        };
        let mut cands = vec![];
        for o in &others {
            let [ox, oy, ow, oh] = *o;
            let ay = align(y, oy, oy + oh, h, oh);
            let ax = align(x, ox, ox + ow, w, ow);
            cands.push([ox + ow, ay]); // right of o
            cands.push([ox - w, ay]); // left of o
            cands.push([ax, oy + oh]); // below o
            cands.push([ax, oy - h]); // above o
        }
        let best = cands
            .into_iter()
            .filter(|c| !others.iter().any(|o| overlaps([c[0], c[1], w, h], *o)))
            .min_by_key(|c| ((c[0] - x) as i64).pow(2) + ((c[1] - y) as i64).pow(2));
        if let Some(b) = best {
            self.draft[i].position = Some(b);
        }
        self.normalize();
    }

    fn normalize(&mut self) {
        let on = self.on();
        let (Some(mx), Some(my)) = (on.iter().map(|i| self.rect_of(*i)[0]).min(), on.iter().map(|i| self.rect_of(*i)[1]).min()) else { return };
        for i in on {
            if let Some(p) = &mut self.draft[i].position {
                p[0] -= mx;
                p[1] -= my;
            }
        }
    }

    /// after a size change: re-attach everything that now overlaps or floats
    fn repack(&mut self, changed: usize) {
        self.snap(changed);
        let on = self.on();
        for &j in &on {
            if j == changed {
                continue;
            }
            let r = self.rect_of(j);
            let hit = on.iter().filter(|k| **k != j).any(|k| {
                let o = self.rect_of(*k);
                r[0] < o[0] + o[2] && o[0] < r[0] + r[2] && r[1] < o[1] + o[3] && o[1] < r[1] + r[3]
            });
            if hit {
                self.snap(j);
            }
        }
    }
}

fn mode_name(m: &ModeInfo) -> String {
    format!("{} × {}", m.w, m.h)
}

impl Setup {
    pub fn page_display(&mut self, ui: &mut egui::Ui, accent: Color32) {
        let ctx = ui.ctx().clone();
        // refresh from crywm when idle (monitor plugged in, etc.)
        let dirty = self.display.draft != self.display.base;
        let stale = self.display.fetched.is_none_or(|t| t.elapsed() > Duration::from_secs(3));
        if stale && !dirty && self.display.drag.is_none() && self.display.confirm.is_none() {
            let cfgm = self.cfg.monitors.clone();
            self.display.reload(&cfgm);
        }
        ctx.request_repaint_after(Duration::from_secs(1));

        if let Some(e) = &self.display.error {
            ui.add_space(10.0);
            ui.label(RichText::new(e).color(Color32::from_rgb(255, 170, 120)));
            return;
        }
        if self.display.outputs.is_empty() {
            ui.spinner();
            return;
        }

        if self.display.draft.len() != self.display.outputs.len() {
            ui.spinner();
            return;
        }

        section(ui, "arrange — drag monitors to match how they sit on your desk");
        self.canvas(ui, accent);

        // monitors that are off
        let off: Vec<usize> = (0..self.display.draft.len()).filter(|i| !self.display.draft[*i].enabled).collect();
        if !off.is_empty() {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("off:").color(Color32::from_gray(130)));
                for i in off {
                    let o = &self.display.outputs[i];
                    if ui.selectable_label(self.display.selected == i, format!("{}  ({})", o.title(), o.name)).clicked() {
                        self.display.selected = i;
                    }
                }
            });
        }

        // apply / revert
        let dirty = self.display.draft != self.display.base;
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            let apply = egui::Button::new(RichText::new("Apply").color(Color32::BLACK).strong()).fill(if dirty { accent } else { Color32::from_gray(70) });
            if ui.add_enabled(dirty && self.display.confirm.is_none(), apply).clicked() {
                self.apply_display();
            }
            if ui.add_enabled(dirty, egui::Button::new("Undo changes")).clicked() {
                self.display.draft = self.display.base.clone();
            }
            if dirty {
                ui.label(RichText::new("not applied yet").color(accent));
            }
        });

        // the selected monitor
        let i = self.display.selected.min(self.display.outputs.len() - 1);
        let o = self.display.outputs[i].clone();
        ui.add_space(10.0);
        let mut head = format!("{}   ", o.title());
        if let Some(inch) = o.inches() {
            head += &format!("{inch:.0}\"   ");
        }
        ui.label(RichText::new(head).size(18.0).strong().color(Color32::WHITE));
        ui.label(RichText::new(format!("{}{}", o.name, if o.enabled { format!("  ·  showing workspace {}", o.workspace) } else { String::new() })).color(Color32::from_gray(130)));
        ui.add_space(4.0);

        let n_on = self.display.on().len();
        row(ui, "use this monitor", |ui| {
            let mut en = self.display.draft[i].enabled;
            let last = en && n_on <= 1;
            ui.add_enabled_ui(!last, |ui| ui.checkbox(&mut en, if last { "the only monitor that's on" } else { "" }));
            if en != self.display.draft[i].enabled {
                self.display.draft[i].enabled = en;
                if en {
                    // put it to the right of everything, then attach
                    let right = self.display.on().into_iter().filter(|j| *j != i).map(|j| self.display.rect_of(j)).map(|r| r[0] + r[2]).max().unwrap_or(0);
                    self.display.draft[i].position = Some([right, 0]);
                    self.display.snap(i);
                } else {
                    if self.display.draft[i].primary {
                        self.display.draft[i].primary = false;
                    }
                    self.display.normalize();
                }
            }
        });
        if !self.display.draft[i].enabled {
            return;
        }
        row(ui, "main monitor", |ui| {
            let mut p = self.display.draft[i].primary;
            ui.checkbox(&mut p, "gets workspace 1 and the pointer when crywm starts or it's plugged in");
            if p != self.display.draft[i].primary {
                for d in &mut self.display.draft {
                    d.primary = false;
                }
                self.display.draft[i].primary = p;
            }
        });

        // resolution + refresh rate
        let cur = {
            let d = &self.display.draft[i];
            cry_common::ipc::pick_mode(&o.modes, &d.mode).map(|k| o.modes[k])
        };
        let mut sizes: Vec<ModeInfo> = vec![];
        for m in &o.modes {
            if !sizes.iter().any(|s| s.w == m.w && s.h == m.h) {
                sizes.push(*m);
            }
        }
        let mut new_mode: Option<ModeInfo> = None;
        row(ui, "resolution", |ui| {
            let text = cur.map(|c| mode_name(&c)).unwrap_or_default();
            egui::ComboBox::from_id_salt(("res", i)).selected_text(text).width(220.0).show_ui(ui, |ui| {
                for s in &sizes {
                    let pref = o.modes.iter().any(|m| m.preferred && m.w == s.w && m.h == s.h);
                    let label = format!("{}{}", mode_name(s), if pref { "   (recommended)" } else { "" });
                    if ui.selectable_label(cur.is_some_and(|c| c.w == s.w && c.h == s.h), label).clicked() {
                        // keep the refresh rate if this size has it, else the best one
                        let same = o.modes.iter().filter(|m| m.w == s.w && m.h == s.h);
                        let keep = cur.and_then(|c| o.modes.iter().find(|m| m.w == s.w && m.h == s.h && m.refresh == c.refresh)).copied();
                        new_mode = keep.or_else(|| same.max_by_key(|m| (m.preferred, m.refresh)).copied());
                    }
                }
            });
        });
        row(ui, "refresh rate", |ui| {
            let text = cur.map(|c| format!("{} Hz", c.hz())).unwrap_or_default();
            egui::ComboBox::from_id_salt(("hz", i)).selected_text(text).width(220.0).show_ui(ui, |ui| {
                if let Some(c) = cur {
                    for m in o.modes.iter().filter(|m| m.w == c.w && m.h == c.h) {
                        if ui.selectable_label(m.refresh == c.refresh, format!("{} Hz", m.hz())).clicked() {
                            new_mode = Some(*m);
                        }
                    }
                }
            });
        });
        if let Some(m) = new_mode {
            self.display.draft[i].mode = m.label();
            self.display.repack(i);
        }
        row(ui, "position", |ui| {
            let mut p = self.display.draft[i].position.unwrap_or([0, 0]);
            let a = ui.add(egui::DragValue::new(&mut p[0]).prefix("x ").speed(4.0));
            let b = ui.add(egui::DragValue::new(&mut p[1]).prefix("y ").speed(4.0));
            if a.changed() || b.changed() {
                self.display.draft[i].position = Some(p);
            }
            if (a.drag_stopped() || a.lost_focus() || b.drag_stopped() || b.lost_focus()) && self.display.draft[i].position != self.display.base.get(i).and_then(|b| b.position) {
                self.display.snap(i);
            }
        });
        row(ui, "scale", |ui| {
            let cur = self.display.draft[i].scale;
            for (k, label) in [(1.0, "100%"), (1.25, "125%"), (1.5, "150%"), (1.75, "175%"), (2.0, "200%")] {
                if ui.selectable_label((cur - k).abs() < 0.01, label).on_hover_text("bigger text and windows; best for sharp screens").clicked() && (cur - k).abs() >= 0.01 {
                    self.display.draft[i].scale = k;
                    self.display.repack(i);
                }
            }
        });
    }

    fn canvas(&mut self, ui: &mut egui::Ui, accent: Color32) {
        let d = &mut self.display;
        let (area, _) = ui.allocate_exact_size(Vec2::new(ui.available_width().min(900.0), 280.0), Sense::hover());
        let p = ui.painter_at(area);
        p.rect_filled(area, 14, Color32::from_rgb(16, 16, 20));
        p.rect_stroke(area, 14, Stroke::new(1.0, Color32::from_rgb(38, 38, 46)), StrokeKind::Inside);

        let on = d.on();
        if on.is_empty() {
            return;
        }
        let view = match &d.drag {
            Some((_, _, v)) => *v,
            None => {
                let rs: Vec<[i32; 4]> = on.iter().map(|i| d.rect_of(*i)).collect();
                let x0 = rs.iter().map(|r| r[0]).min().unwrap_or(0) as f32;
                let y0 = rs.iter().map(|r| r[1]).min().unwrap_or(0) as f32;
                let x1 = rs.iter().map(|r| r[0] + r[2]).max().unwrap_or(1) as f32;
                let y1 = rs.iter().map(|r| r[1] + r[3]).max().unwrap_or(1) as f32;
                let inner = area.shrink(36.0);
                let scale = (inner.width() / (x1 - x0)).min(inner.height() / (y1 - y0)).min(0.2);
                let used = Vec2::new((x1 - x0) * scale, (y1 - y0) * scale);
                let origin = inner.center() - used / 2.0 - Vec2::new(x0 * scale, y0 * scale);
                View { scale, origin }
            }
        };
        let to_screen = |r: [i32; 4], pos: Option<[f32; 2]>| -> Rect {
            let (x, y) = pos.map(|p| (p[0], p[1])).unwrap_or((r[0] as f32, r[1] as f32));
            Rect::from_min_size(view.origin + Vec2::new(x, y) * view.scale, Vec2::new(r[2] as f32, r[3] as f32) * view.scale).shrink(2.0)
        };

        let mut snap_after = None;
        // draw the dragged one last (on top)
        let mut order = on.clone();
        if let Some((k, _, _)) = d.drag {
            order.retain(|i| *i != k);
            order.push(k);
        }
        for i in order {
            let r = d.rect_of(i);
            let dragpos = d.drag.as_ref().filter(|(k, _, _)| *k == i).map(|(_, p, _)| *p);
            let sr = to_screen(r, dragpos);
            let resp = ui.interact(sr, ui.scope_id().with(("mon", i)), Sense::click_and_drag());
            let sel = d.selected == i;
            let fill = if sel {
                accent.gamma_multiply(0.30)
            } else if resp.hovered() {
                Color32::from_rgb(52, 52, 62)
            } else {
                Color32::from_rgb(40, 40, 48)
            };
            p.rect_filled(sr, 8, fill);
            p.rect_stroke(sr, 8, Stroke::new(if sel { 2.0 } else { 1.0 }, if sel { accent } else { Color32::from_gray(90) }), StrokeKind::Inside);
            let o = &d.outputs[i];
            p.text(sr.center() - Vec2::new(0.0, 8.0), Align2::CENTER_CENTER, format!("{}", i + 1), FontId::proportional((sr.height() * 0.32).clamp(14.0, 40.0)), Color32::WHITE);
            let (w, h) = d.size_of(i);
            p.text(sr.center_bottom() - Vec2::new(0.0, 22.0), Align2::CENTER_CENTER, &o.name, FontId::proportional(11.5), Color32::from_gray(200));
            p.text(sr.center_bottom() - Vec2::new(0.0, 9.0), Align2::CENTER_CENTER, format!("{w}×{h}"), FontId::proportional(10.5), Color32::from_gray(140));
            if d.draft[i].primary {
                p.circle_filled(sr.left_top() + Vec2::new(12.0, 12.0), 4.0, accent);
            }

            if resp.clicked() || resp.drag_started() {
                d.selected = i;
            }
            if resp.drag_started() {
                d.drag = Some((i, [r[0] as f32, r[1] as f32], view));
            }
            if resp.dragged() {
                if let Some((k, pos, v)) = &mut d.drag {
                    if *k == i {
                        let delta = resp.drag_delta() / v.scale;
                        pos[0] += delta.x;
                        pos[1] += delta.y;
                        d.draft[i].position = Some([pos[0].round() as i32, pos[1].round() as i32]);
                    }
                }
            }
            if resp.drag_stopped() {
                d.drag = None;
                snap_after = Some(i);
            }
        }
        if let Some(i) = snap_after {
            d.snap(i);
        }
        if d.drag.is_none() && on.len() > 1 {
            p.text(area.right_bottom() - Vec2::new(12.0, 10.0), Align2::RIGHT_BOTTOM, "the dot marks the main monitor", FontId::proportional(11.0), Color32::from_gray(100));
        }
    }

    fn apply_display(&mut self) {
        let prev = self.cfg.monitors.clone();
        // keep entries for monitors that aren't plugged in right now
        let mut next: Vec<MonitorCfg> = prev.iter().filter(|m| !self.display.draft.iter().any(|d| d.name == m.name)).cloned().collect();
        next.extend(self.display.draft.iter().cloned());
        self.cfg.monitors = next;
        self.save_now();
        self.display.base = self.display.draft.clone();
        self.display.confirm = Some((prev, Instant::now()));
    }

    pub fn keep_dialog(&mut self, ctx: &egui::Context, accent: Color32) {
        let Some((_, at)) = self.display.confirm.clone() else { return };
        let left = KEEP_SECS.saturating_sub(at.elapsed().as_secs());
        let mut keep = false;
        let mut revert = self.display.revert_due();
        egui::Window::new("keep-display")
            .title_bar(false)
            .resizable(false)
            .collapsible(false)
            .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
            .frame(egui::Frame::window(&ctx.global_style()).fill(Color32::from_rgb(20, 20, 24)).inner_margin(22.0).corner_radius(16))
            .show(ctx, |ui| {
                ui.label(RichText::new("Keep these display settings?").size(18.0).strong().color(Color32::WHITE));
                ui.label(RichText::new(format!("Going back to the previous settings in {left} s.")).color(Color32::from_gray(160)));
                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    if ui.add_sized([130.0, 34.0], egui::Button::new(RichText::new("Keep changes").color(Color32::BLACK).strong()).fill(accent)).clicked() {
                        keep = true;
                    }
                    if ui.add_sized([110.0, 34.0], egui::Button::new("Revert")).clicked() {
                        revert = true;
                    }
                });
            });
        ctx.request_repaint_after(Duration::from_millis(250));
        if keep {
            self.display.confirm = None;
            self.display.fetched = None;
        } else if revert {
            if let Some(prev) = self.display.take_revert() {
                self.cfg.monitors = prev;
                self.save_now();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn two() -> Display {
        let m = |name: &str, w, h| OutputInfo { name: name.into(), modes: vec![ModeInfo { w, h, refresh: 60_000, preferred: true }], enabled: true, ..Default::default() };
        let d = |name: &str, mode: &str, p: [i32; 2]| MonitorCfg { name: name.into(), enabled: true, mode: mode.into(), position: Some(p), primary: false, scale: 1.0 };
        Display {
            outputs: vec![m("A", 1920, 1080), m("B", 1280, 1024)],
            draft: vec![d("A", "1920x1080@60", [0, 0]), d("B", "1280x1024@60", [1920, 0])],
            ..Default::default()
        }
    }

    #[test]
    fn revert_after_timeout_keeps_draft_usable() {
        let mut d = two();
        let before = d.draft.clone();
        let mut prev = before.clone();
        prev[1].position = Some([0, 1080]);
        d.draft[1].mode = "1024x768@60".into();
        d.confirm = Some((prev.clone(), Instant::now() - Duration::from_secs(KEEP_SECS + 1)));
        assert!(d.revert_due());
        assert_eq!(d.take_revert(), Some(prev.clone()));
        assert!(d.confirm.is_none());
        assert_eq!(d.draft.len(), d.outputs.len(), "page must still be drawable");
        assert_eq!(d.draft, prev);
        assert_eq!(d.draft, d.base);
        assert!(!d.revert_due());
    }

    #[test]
    fn dropped_on_top_moves_out() {
        let mut d = two();
        d.draft[1].position = Some([300, 200]); // overlapping A
        d.snap(1);
        let b = d.rect_of(1);
        let a = d.rect_of(0);
        let overlap = a[0] < b[0] + b[2] && b[0] < a[0] + a[2] && a[1] < b[1] + b[3] && b[1] < a[1] + a[3];
        assert!(!overlap, "{a:?} {b:?}");
    }

    #[test]
    fn dropped_below_attaches_below_and_normalizes() {
        let mut d = two();
        d.draft[1].position = Some([350, 1500]); // far below, a bit right
        d.snap(1);
        let b = d.rect_of(1);
        assert_eq!(b[1], 1080, "attached to A's bottom edge");
        assert_eq!(d.rect_of(0), [0, 0, 1920, 1080]);
    }

    #[test]
    fn dropped_left_puts_a_at_right_and_starts_at_zero() {
        let mut d = two();
        d.draft[1].position = Some([-1500, 30]); // left of A, tops almost aligned
        d.snap(1);
        assert_eq!(d.rect_of(1), [0, 0, 1280, 1024], "B snapped left with tops aligned");
        assert_eq!(d.rect_of(0), [1280, 0, 1920, 1080]);
    }

    #[test]
    fn bigger_resolution_repacks_neighbour() {
        let mut d = two();
        d.outputs[0].modes.push(ModeInfo { w: 2560, h: 1440, refresh: 60_000, preferred: false });
        d.draft[0].mode = "2560x1440@60".into();
        d.repack(0);
        let a = d.rect_of(0);
        let b = d.rect_of(1);
        assert!(b[0] >= a[0] + a[2] || b[1] >= a[1] + a[3] || a[0] >= b[0] + b[2] || a[1] >= b[1] + b[3], "{a:?} {b:?}");
    }
}
