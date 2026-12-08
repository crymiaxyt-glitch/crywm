//! Keyboard shortcuts, pointer handling and floating move/resize grabs.

use smithay::{
    backend::input::{
        AbsolutePositionEvent, Axis, AxisSource, ButtonState, Event, GestureBeginEvent, GestureEndEvent,
        GesturePinchUpdateEvent as _, GestureSwipeUpdateEvent as _, InputBackend, InputEvent, KeyState,
        KeyboardKeyEvent, PointerAxisEvent, PointerButtonEvent, PointerMotionEvent,
    },
    desktop::Window,
    input::{
        keyboard::{keysyms, FilterResult, Keysym, ModifiersState},
        pointer::{
            AxisFrame, ButtonEvent, Focus, GestureHoldBeginEvent, GestureHoldEndEvent, GesturePinchBeginEvent,
            GesturePinchEndEvent, GesturePinchUpdateEvent, GestureSwipeBeginEvent, GestureSwipeEndEvent,
            GestureSwipeUpdateEvent, GrabStartData, MotionEvent, PointerGrab, PointerInnerHandle, RelativeMotionEvent,
        },
    },
    reexports::wayland_server::protocol::wl_surface::WlSurface,
    utils::{Logical, Point, Rectangle, Size, SERIAL_COUNTER},
};

use crate::{
    config::Config,
    state::{wd, Backend, CryState, Layout},
};

const BTN_LEFT: u32 = 0x110;
const BTN_RIGHT: u32 = 0x111;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Mods {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub logo: bool,
}

impl Mods {
    fn from_state(m: &ModifiersState) -> Mods {
        Mods { ctrl: m.ctrl, alt: m.alt, shift: m.shift, logo: m.logo }
    }
}

#[derive(Debug, Clone)]
pub enum Action {
    Spawn(String),
    Terminal,
    Launcher,
    Close,
    Quit,
    Reload,
    Focus(i32),
    Swap(i32),
    Promote,
    Ratio(f32),
    SetLayout(Option<Layout>),
    ToggleFloat,
    Fullscreen,
    Workspace(usize),
    MoveTo(usize),
    Vt(i32),
    NextWallpaper,
    Screenshot,
    ScreenshotNow,
    NightLight,
    WorkspaceRel(i32),
    /// move the focused window to the monitor in a direction (dx, dy)
    MoveToMonitor(i32, i32),
    Power,
    Volume(String),
    Brightness(String),
    Lock,
}

#[derive(Debug, Clone)]
pub struct Bind {
    pub mods: Mods,
    pub sym: Keysym,
    pub action: Action,
}

/// Keep an action argument a single, harmless shell word.
fn sh_word(s: &str) -> String {
    s.chars().filter(|c| c.is_ascii_alphanumeric() || "+-.%".contains(*c)).collect()
}

pub fn parse_action(s: &str) -> Option<Action> {
    let s = s.trim();
    let (head, rest) = s.split_once(char::is_whitespace).map(|(a, b)| (a, b.trim())).unwrap_or((s, ""));
    Some(match head {
        "spawn" | "exec" => Action::Spawn(rest.to_string()),
        "terminal" => Action::Terminal,
        "launcher" => Action::Launcher,
        "close" | "kill" => Action::Close,
        "quit" | "exit" => Action::Quit,
        "reload" => Action::Reload,
        "focus" => Action::Focus(if rest.starts_with('p') { -1 } else { 1 }),
        "swap" => Action::Swap(if rest.starts_with('p') { -1 } else { 1 }),
        "promote" | "zoom" => Action::Promote,
        "ratio" => Action::Ratio(rest.parse().ok()?),
        "layout" => Action::SetLayout(match rest {
            "cycle" | "next" => None,
            l => Some(Layout::parse(l)),
        }),
        "toggle-float" | "float" => Action::ToggleFloat,
        "wallpaper" => Action::NextWallpaper,
        "screenshot" | "shot" => Action::Screenshot,
        "screenshot-now" | "screenshot-full" => Action::ScreenshotNow,
        "night-light" | "nightlight" => Action::NightLight,
        "power" | "power-menu" => Action::Power,
        "lock" => Action::Lock,
        "volume" => Action::Volume(rest.to_string()),
        "brightness" => Action::Brightness(rest.to_string()),
        "fullscreen" => Action::Fullscreen,
        "workspace" => match rest {
            "next" => Action::WorkspaceRel(1),
            "prev" => Action::WorkspaceRel(-1),
            n => Action::Workspace(n.parse::<usize>().ok()?.clamp(1, 9) - 1),
        },
        "move-to-workspace" | "move" => Action::MoveTo(rest.parse::<usize>().ok()?.clamp(1, 9) - 1),
        "move-to-monitor" => match rest {
            "left" => Action::MoveToMonitor(-1, 0),
            "right" => Action::MoveToMonitor(1, 0),
            "up" => Action::MoveToMonitor(0, -1),
            "down" => Action::MoveToMonitor(0, 1),
            _ => return None,
        },
        _ => return None,
    })
}

pub fn parse_binds(cfg: &Config) -> Vec<Bind> {
    let modkey = cfg.general.modkey.to_lowercase();
    let mut out = vec![];
    for (combo, action) in &cfg.binds {
        let mut mods = Mods::default();
        let mut sym = None;
        for part in combo.split('+') {
            let p = part.trim();
            let pl = p.to_lowercase();
            let pl = if pl == "mod" { modkey.clone() } else { pl };
            match pl.as_str() {
                "super" | "logo" | "win" | "mod4" => mods.logo = true,
                "alt" | "mod1" => mods.alt = true,
                "ctrl" | "control" => mods.ctrl = true,
                "shift" => mods.shift = true,
                _ => {
                    let name = match pl.as_str() {
                        "enter" => "Return",
                        "esc" => "Escape",
                        _ => p,
                    };
                    let k = smithay::input::keyboard::xkb::keysym_from_name(
                        name,
                        smithay::input::keyboard::xkb::KEYSYM_CASE_INSENSITIVE,
                    );
                    if k.raw() == keysyms::KEY_NoSymbol {
                        tracing::warn!("unknown key '{p}' in bind '{combo}'");
                    } else {
                        sym = Some(k);
                    }
                }
            }
        }
        match (sym, parse_action(action)) {
            (Some(sym), Some(action)) => out.push(Bind { mods, sym, action }),
            (_, None) => tracing::warn!("unknown action '{action}' for '{combo}'"),
            _ => {}
        }
    }
    out
}

fn lower(k: Keysym) -> u32 {
    let r = k.raw();
    if (0x41..=0x5a).contains(&r) { r + 0x20 } else { r }
}

impl CryState {
    fn mod_down(&self) -> bool {
        let kb = self.seat.get_keyboard().unwrap();
        let m = kb.modifier_state();
        if self.cfg.general.modkey.eq_ignore_ascii_case("alt") { m.alt } else { m.logo }
    }

    pub fn process_input_event<I: InputBackend>(&mut self, event: InputEvent<I>) {
        if !matches!(event, InputEvent::DeviceAdded { .. } | InputEvent::DeviceRemoved { .. }) {
            self.activity();
        }
        match event {
            InputEvent::Keyboard { event } => self.on_key(event.key_code().raw(), event.state(), event.time_msec(), event.key_code()),
            InputEvent::PointerMotion { event } => {
                let pos = self.pointer_pos + event.delta();
                let pos = self.clamp_to_outputs(pos);
                self.pointer_moved(pos, event.time_msec());
            }
            InputEvent::PointerMotionAbsolute { event } => {
                let Some(g) = self.output_geo(0) else { return };
                let pos = event.position_transformed(g.size) + g.loc.to_f64();
                self.pointer_moved(pos, event.time_msec());
            }
            InputEvent::PointerButton { event } => self.on_button(event.button_code(), event.state(), event.time_msec()),
            InputEvent::PointerAxis { event } => {
                let source = event.source();
                let k = self.cfg.input.scroll_speed.clamp(0.1, 10.0);
                let h = k * event.amount(Axis::Horizontal).unwrap_or_else(|| event.amount_v120(Axis::Horizontal).unwrap_or(0.0) * 15.0 / 120.);
                let v = k * event.amount(Axis::Vertical).unwrap_or_else(|| event.amount_v120(Axis::Vertical).unwrap_or(0.0) * 15.0 / 120.);
                let mut frame = AxisFrame::new(event.time_msec()).source(source);
                if h != 0.0 {
                    frame = frame.value(Axis::Horizontal, h);
                    if let Some(d) = event.amount_v120(Axis::Horizontal) {
                        frame = frame.v120(Axis::Horizontal, d as i32);
                    }
                }
                if v != 0.0 {
                    frame = frame.value(Axis::Vertical, v);
                    if let Some(d) = event.amount_v120(Axis::Vertical) {
                        frame = frame.v120(Axis::Vertical, d as i32);
                    }
                }
                if source == AxisSource::Finger {
                    if event.amount(Axis::Horizontal) == Some(0.0) {
                        frame = frame.stop(Axis::Horizontal);
                    }
                    if event.amount(Axis::Vertical) == Some(0.0) {
                        frame = frame.stop(Axis::Vertical);
                    }
                }
                let p = self.seat.get_pointer().unwrap();
                p.axis(self, frame);
                p.frame(self);
            }
            InputEvent::GestureSwipeBegin { event } => {
                let ours = self.cfg.input.swipe_workspaces
                    && event.fingers() == self.cfg.input.swipe_fingers
                    && self.locked.is_none();
                if ours {
                    self.swipe = Some(crate::gesture::Swipe::default());
                } else {
                    let p = self.seat.get_pointer().unwrap();
                    let serial = SERIAL_COUNTER.next_serial();
                    p.gesture_swipe_begin(self, &GestureSwipeBeginEvent { serial, time: event.time_msec(), fingers: event.fingers() });
                }
            }
            InputEvent::GestureSwipeUpdate { event } => {
                if let Some(s) = &mut self.swipe {
                    s.update(event.delta_x(), event.delta_y());
                } else {
                    let p = self.seat.get_pointer().unwrap();
                    p.gesture_swipe_update(self, &GestureSwipeUpdateEvent { time: event.time_msec(), delta: event.delta() });
                }
            }
            InputEvent::GestureSwipeEnd { event } => {
                if let Some(s) = self.swipe.take() {
                    let step = s.finish(event.cancelled(), self.cfg.input.swipe_invert);
                    let cur = self.workspaces.get(self.active_ws()).map(|w| w.num).unwrap_or(0);
                    if let Some(n) = crate::gesture::target(cur, step, 9) {
                        self.switch_workspace(n);
                    }
                } else {
                    let p = self.seat.get_pointer().unwrap();
                    let serial = SERIAL_COUNTER.next_serial();
                    p.gesture_swipe_end(self, &GestureSwipeEndEvent { serial, time: event.time_msec(), cancelled: event.cancelled() });
                }
            }
            InputEvent::GesturePinchBegin { event } => {
                let p = self.seat.get_pointer().unwrap();
                let serial = SERIAL_COUNTER.next_serial();
                p.gesture_pinch_begin(self, &GesturePinchBeginEvent { serial, time: event.time_msec(), fingers: event.fingers() });
            }
            InputEvent::GesturePinchUpdate { event } => {
                let p = self.seat.get_pointer().unwrap();
                p.gesture_pinch_update(
                    self,
                    &GesturePinchUpdateEvent { time: event.time_msec(), delta: event.delta(), scale: event.scale(), rotation: event.rotation() },
                );
            }
            InputEvent::GesturePinchEnd { event } => {
                let p = self.seat.get_pointer().unwrap();
                let serial = SERIAL_COUNTER.next_serial();
                p.gesture_pinch_end(self, &GesturePinchEndEvent { serial, time: event.time_msec(), cancelled: event.cancelled() });
            }
            InputEvent::GestureHoldBegin { event } => {
                let p = self.seat.get_pointer().unwrap();
                let serial = SERIAL_COUNTER.next_serial();
                p.gesture_hold_begin(self, &GestureHoldBeginEvent { serial, time: event.time_msec(), fingers: event.fingers() });
            }
            InputEvent::GestureHoldEnd { event } => {
                let p = self.seat.get_pointer().unwrap();
                let serial = SERIAL_COUNTER.next_serial();
                p.gesture_hold_end(self, &GestureHoldEndEvent { serial, time: event.time_msec(), cancelled: event.cancelled() });
            }
            _ => {}
        }
    }

    fn clamp_to_outputs(&self, pos: Point<f64, Logical>) -> Point<f64, Logical> {
        if self.output_at(pos).is_some() {
            return pos;
        }
        let Some(g) = self.output_geo(self.active_output) else { return pos };
        let x = pos.x.clamp(g.loc.x as f64, (g.loc.x + g.size.w) as f64 - 1.0);
        let y = pos.y.clamp(g.loc.y as f64, (g.loc.y + g.size.h) as f64 - 1.0);
        let p: Point<f64, Logical> = (x, y).into();
        // allow crossing to a neighbouring output horizontally
        if self.output_at((pos.x, y).into()).is_some() { (pos.x, y).into() } else { p }
    }

    fn on_key(&mut self, code: u32, state: KeyState, time: u32, keycode: smithay::input::keyboard::Keycode) {
        let serial = SERIAL_COUNTER.next_serial();
        let kb = self.seat.get_keyboard().unwrap();
        let action = kb.input::<Option<Action>, _>(self, keycode, state, serial, time, |st, mods, h| {
            if state == KeyState::Released {
                if let Some(i) = st.suppressed_keys.iter().position(|k| *k == code) {
                    st.suppressed_keys.remove(i);
                    return FilterResult::Intercept(None);
                }
                return FilterResult::Forward;
            }
            // VT switching and emergency exit
            for sym in h.modified_syms() {
                let r = sym.raw();
                if (keysyms::KEY_XF86Switch_VT_1..=keysyms::KEY_XF86Switch_VT_12).contains(&r) {
                    st.suppressed_keys.push(code);
                    return FilterResult::Intercept(Some(Action::Vt((r - keysyms::KEY_XF86Switch_VT_1 + 1) as i32)));
                }
            }
            // locked: keys go to the lock screen; nothing else (not even quit) runs.
            // With no live lock client, a key press starts a new one.
            if st.locked.is_some() {
                let alive = st.locked.as_ref().is_some_and(|l| l.surfaces.iter().any(|(_, s)| s.alive()));
                if !alive {
                    st.suppressed_keys.push(code);
                    return FilterResult::Intercept(Some(Action::Lock));
                }
                return FilterResult::Forward;
            }
            let m = Mods::from_state(mods);
            if m.ctrl && m.alt && h.raw_syms().iter().any(|s| s.raw() == keysyms::KEY_BackSpace) {
                st.suppressed_keys.push(code);
                return FilterResult::Intercept(Some(Action::Quit));
            }
            for sym in h.raw_syms() {
                if let Some(b) = st.binds.iter().find(|b| b.mods == m && lower(b.sym) == lower(sym)) {
                    st.suppressed_keys.push(code);
                    return FilterResult::Intercept(Some(b.action.clone()));
                }
            }
            FilterResult::Forward
        });
        if let Some(Some(a)) = action {
            self.run_action(a);
        }
    }

    pub fn run_action(&mut self, a: Action) {
        tracing::debug!("action: {a:?}");
        if self.locked.is_some() && !matches!(a, Action::Lock | Action::Vt(_) | Action::Volume(_) | Action::Brightness(_)) {
            tracing::debug!("locked: ignoring {a:?}");
            return;
        }
        let wsi = self.active_ws();
        match a {
            Action::Lock => self.spawn_locker(),
            Action::Spawn(c) => self.spawn(&c),
            Action::Terminal => self.spawn(&self.cfg.general.terminal.clone()),
            Action::Launcher => {
                if self.cfg.components.launcher && crate::components::available("launcher") {
                    self.spawn(&crate::components::bin("launcher").to_string_lossy());
                } else {
                    self.spawn(&self.cfg.general.launcher.clone());
                }
            }
            Action::Power => {
                if self.cfg.components.power && crate::components::available("power") {
                    self.spawn(&crate::components::bin("power").to_string_lossy());
                } else {
                    self.run_action(Action::Quit);
                }
            }
            Action::Volume(arg) | Action::Brightness(arg) if !crate::components::available("osd") => {
                tracing::warn!("volume/brightness keys need cry-osd ({arg})");
            }
            Action::Volume(arg) => {
                let b = crate::components::bin("osd");
                self.spawn(&format!("{} volume {}", b.to_string_lossy(), sh_word(&arg)));
            }
            Action::Brightness(arg) => {
                let b = crate::components::bin("osd");
                self.spawn(&format!("{} brightness {}", b.to_string_lossy(), sh_word(&arg)));
            }
            Action::Close => {
                if let Some(w) = self.focused_window() {
                    if let Some(t) = w.toplevel() {
                        t.send_close();
                    } else {
                        CryState::x11_close(&w);
                    }
                }
            }
            Action::Quit => {
                tracing::info!("bye 💧");
                self.signal.stop();
            }
            Action::Reload => self.reload_config(),
            Action::Focus(dir) => {
                let ws = &self.workspaces[wsi];
                if ws.windows.is_empty() {
                    return;
                }
                let n = ws.windows.len() as i32;
                let i = ws.focused.as_ref().and_then(|f| ws.windows.iter().position(|w| w == f)).unwrap_or(0) as i32;
                let next = ws.windows[((i + dir).rem_euclid(n)) as usize].clone();
                self.focus(Some(next));
                self.arrange();
            }
            Action::Swap(dir) => {
                let ws = &mut self.workspaces[wsi];
                let Some(f) = ws.focused.clone() else { return };
                let n = ws.windows.len() as i32;
                if let Some(i) = ws.windows.iter().position(|w| *w == f) {
                    let j = (i as i32 + dir).rem_euclid(n) as usize;
                    ws.windows.swap(i, j);
                    self.arrange();
                }
            }
            Action::Promote => {
                let ws = &mut self.workspaces[wsi];
                let Some(f) = ws.focused.clone() else { return };
                if let Some(i) = ws.windows.iter().position(|w| *w == f) {
                    let w = ws.windows.remove(i);
                    if i == 0 && !ws.windows.is_empty() {
                        // already master: swap with the next one
                        ws.windows.insert(1, w);
                    } else {
                        ws.windows.insert(0, w);
                    }
                    self.arrange();
                }
            }
            Action::Ratio(d) => {
                let ws = &mut self.workspaces[wsi];
                ws.ratio = (ws.ratio + d).clamp(0.15, 0.85);
                self.arrange();
            }
            Action::SetLayout(l) => {
                let ws = &mut self.workspaces[wsi];
                ws.layout = l.unwrap_or(ws.layout.next());
                tracing::info!("layout: {:?}", ws.layout);
                self.arrange();
            }
            Action::ToggleFloat => {
                let Some(w) = self.focused_window() else { return };
                {
                    let mut d = wd(&w);
                    d.floating = !d.floating;
                    if d.floating {
                        let t = d.target;
                        d.float_geo = Some(Rectangle::new(
                            t.loc + Point::from((t.size.w / 8, t.size.h / 8)),
                            Size::from((t.size.w * 3 / 4, t.size.h * 3 / 4)),
                        ));
                    }
                }
                self.arrange();
                self.focus(Some(w));
            }
            Action::Fullscreen => {
                let Some(w) = self.focused_window() else { return };
                {
                    let mut d = wd(&w);
                    d.fullscreen = !d.fullscreen;
                }
                self.arrange();
            }
            Action::Workspace(n) => self.switch_workspace(n),
            Action::WorkspaceRel(d) => {
                let cur = self.workspaces.get(wsi).map(|w| w.num).unwrap_or(0);
                let n = (cur as i32 + d).rem_euclid(9) as usize;
                self.switch_workspace(n);
            }
            Action::MoveToMonitor(dx, dy) => {
                let Some(w) = self.focused_window() else { return };
                let Some(from) = self.output_geo(self.active_output) else { return };
                let c = from.loc + Point::from((from.size.w / 2, from.size.h / 2));
                // nearest monitor whose center lies that way
                let mut best: Option<(i64, usize)> = None;
                for i in 0..self.outputs.len() {
                    if i == self.active_output {
                        continue;
                    }
                    let Some(g) = self.output_geo(i) else { continue };
                    let oc = g.loc + Point::from((g.size.w / 2, g.size.h / 2));
                    let (ex, ey) = ((oc.x - c.x) as i64, (oc.y - c.y) as i64);
                    let along = ex * dx as i64 + ey * dy as i64;
                    if along <= 0 {
                        continue;
                    }
                    let across = (ex * dy as i64 - ey * dx as i64).abs();
                    let score = along + 2 * across;
                    if best.is_none_or(|b| score < b.0) {
                        best = Some((score, i));
                    }
                }
                let Some((_, oi)) = best else { return };
                let to = self.output_geo(oi).unwrap_or(from);
                // floating windows keep their place relative to the monitor
                {
                    let mut d = wd(&w);
                    if let Some(g) = d.float_geo {
                        let rx = (g.loc.x - from.loc.x) as f64 / from.size.w.max(1) as f64;
                        let ry = (g.loc.y - from.loc.y) as f64 / from.size.h.max(1) as f64;
                        let loc = to.loc + Point::from(((rx * to.size.w as f64) as i32, (ry * to.size.h as f64) as i32));
                        d.float_geo = Some(Rectangle::new(loc, g.size));
                    }
                    d.anim_start = None;
                }
                let target = self.outputs[oi].1;
                self.move_window_to_ws(&w, target);
                // the pointer follows so focus doesn't jump back
                if let Some(g) = self.output_geo(oi) {
                    self.pointer_pos = (g.loc + Point::from((g.size.w / 2, g.size.h / 2))).to_f64();
                }
                self.active_output = oi;
                self.request_redraw();
            }
            Action::NextWallpaper => self.next_wallpaper(),
            Action::Screenshot => self.print_key(),
            Action::ScreenshotNow => self.screenshot_now(),
            Action::NightLight => {
                // flip it and remember: the saved config reloads into the same state
                let n = &mut self.cfg.night;
                if self.night_on {
                    n.enabled = false;
                    n.always = false;
                } else {
                    // turned on outside the schedule: the user wants it now
                    n.enabled = true;
                    if !crate::capture::local_minutes().is_some_and(|m| n.active_at(m)) {
                        n.always = true;
                    }
                }
                if let Err(e) = self.cfg.save() {
                    tracing::warn!("couldn't save the night light setting: {e}");
                }
                self.update_night();
            }
            Action::MoveTo(n) => {
                let n = self.ws_here(n);
                if n == wsi {
                    return;
                }
                let Some(w) = self.focused_window() else { return };
                self.remove_window(&w);
                let t = &mut self.workspaces[n];
                t.windows.push(w.clone());
                t.float_stack.push(w.clone());
                t.focused = Some(w.clone());
                w.set_activated(false);
                self.arrange();
                let f = self.workspaces[wsi].focused.clone();
                self.focus(f);
            }
            Action::Vt(n) => {
                if let Backend::Udev(u) = &mut self.backend {
                    if let Err(e) = u.change_vt(n) {
                        tracing::warn!("vt switch failed: {e}");
                    }
                }
            }
        }
    }

    /// Show a workspace (global index) on its own monitor and make that monitor active.
    pub fn show_ws(&mut self, idx: usize) {
        let Some(ws) = self.workspaces.get(idx) else { return };
        let (name, num) = (ws.output.clone(), ws.num);
        if let Some(oi) = self.outputs.iter().position(|(o, _)| o.name() == name) {
            self.active_output = oi;
            self.switch_workspace(num);
        }
    }

    /// Show workspace `num` (0..9) of the focused monitor. Other monitors
    /// keep theirs: windows only change monitors by mod+drag or
    /// mod+ctrl+arrows.
    pub fn switch_workspace(&mut self, num: usize) {
        let oi = self.active_output;
        let Some((_, cur)) = self.outputs.get(oi).cloned() else { return };
        let n = self.ws_here(num);
        if cur == n {
            return;
        }
        self.outputs[oi].1 = n;
        // windows on the new workspace appear in place (no slide from old spots)
        for w in self.workspaces[n].windows.clone() {
            let mut d = wd(&w);
            d.anim_start = None;
        }
        tracing::info!("workspace {} on {}", num + 1, self.outputs[oi].0.name());
        self.arrange();
        let width = self.output_geo(oi).map(|g| g.size.w as f64).unwrap_or(1000.0);
        let dir = if num > self.workspaces[cur].num { 1.0 } else { -1.0 };
        let anim = if self.cfg.look.animations { self.cfg.look.workspace_animation.clone() } else { "none".into() };
        let now = std::time::Instant::now();
        for w in self.workspaces[n].windows.clone() {
            let mut d = wd(&w);
            d.pos = d.target.loc.to_f64();
            d.anim_start = None;
            match anim.as_str() {
                "slide" => {
                    d.anim_from = d.pos + Point::from((dir * width * 0.35, 0.0));
                    d.pos = d.anim_from;
                    d.anim_start = Some(now);
                    d.ws_fade = Some(now);
                    self.animating = true;
                }
                "fade" => {
                    d.ws_fade = Some(now);
                    self.animating = true;
                }
                _ => {}
            }
        }
        let f = self.workspaces[n].focused.clone().or_else(|| self.workspaces[n].windows.first().cloned());
        self.focus(f);
    }

    fn pointer_moved(&mut self, pos: Point<f64, Logical>, time: u32) {
        self.pointer_pos = pos;
        if let Some(o) = self.output_at(pos) {
            self.active_output = o;
        }
        let serial = SERIAL_COUNTER.next_serial();
        let under = self.surface_under(pos);
        let p = self.seat.get_pointer().unwrap();

        // not while a menu is open: brushing past a neighbour would close it
        if self.cfg.general.focus_follows_mouse && !p.is_grabbed() && self.layer_focus.is_none() && !self.menu_open() {
            if let Some(w) = self.window_under(pos) {
                if self.focused_window().as_ref() != Some(&w) {
                    self.focus(Some(w));
                }
            }
        }
        p.motion(self, under, &MotionEvent { location: pos, serial, time });
        p.frame(self);
        self.request_redraw();
    }

    /// Move / resize a window with the pointer (mod+drag, or a client asking).
    /// A tiled window pops out as floating.
    pub fn start_float_grab(&mut self, w: Window, mode: GrabMode, button: u32) {
        if self.locked.is_some() {
            return;
        }
        let p = self.seat.get_pointer().unwrap();
        if p.is_grabbed() {
            return;
        }
        let serial = SERIAL_COUNTER.next_serial();
        let wsi = self.ws_of(&w).unwrap_or(0);
        let floating = wd(&w).floating || self.workspaces[wsi].layout == Layout::Float;
        // resizing a tiled window moves the split between master and stack
        // instead of popping the window out of the layout
        if !floating && mode == GrabMode::Resize {
            if wd(&w).fullscreen {
                return;
            }
            let layout = self.workspaces[wsi].layout;
            let tiled: Vec<Window> = self.workspaces[wsi].windows.iter().filter(|x| !self.is_floating(wsi, x) && !wd(x).fullscreen).cloned().collect();
            if tiled.len() < 2 || !matches!(layout, Layout::Tile | Layout::Dwindle | Layout::Center) {
                return; // nothing to resize against (monocle, grid, a lone window)
            }
            let geo = wd(&w).target;
            let width = self.outputs.iter().find(|(_, i)| *i == wsi).and_then(|(o, _)| self.space.output_geometry(o)).map(|g| g.size.w).unwrap_or(1920);
            let center_x = geo.loc.x as f64 + geo.size.w as f64 / 2.0;
            let factor = split_factor(layout, tiled.first() == Some(&w), self.pointer_pos.x < center_x);
            let start = GrabStartData { focus: None, button, location: self.pointer_pos };
            self.grab_cursor = Some(smithay::input::pointer::CursorIcon::EwResize);
            let initial = self.workspaces[wsi].ratio;
            p.set_grab(self, TileGrab { start, ws: wsi, initial, width: width.max(1) as f64, factor }, serial, Focus::Clear);
            return;
        }
        if !floating {
            let mut d = wd(&w);
            d.floating = true;
            d.float_geo = Some(d.target);
        }
        self.arrange();
        let start = GrabStartData { focus: None, button, location: self.pointer_pos };
        let initial = wd(&w).target;
        self.grab_cursor = Some(match mode {
            GrabMode::Move => smithay::input::pointer::CursorIcon::Grabbing,
            GrabMode::Resize => smithay::input::pointer::CursorIcon::SeResize,
        });
        p.set_grab(self, FloatGrab { start, window: w, mode, initial }, serial, Focus::Clear);
    }

    fn on_button(&mut self, button: u32, state: ButtonState, time: u32) {
        let serial = SERIAL_COUNTER.next_serial();
        let p = self.seat.get_pointer().unwrap();
        if state == ButtonState::Pressed && !p.is_grabbed() && self.locked.is_none() {
            if let Some(w) = self.window_under(self.pointer_pos) {
                self.focus(Some(w.clone()));
                if self.mod_down() && (button == BTN_LEFT || button == BTN_RIGHT) {
                    let mode = if button == BTN_LEFT { GrabMode::Move } else { GrabMode::Resize };
                    self.start_float_grab(w, mode, button);
                    return;
                }
            }
        }
        p.button(self, &ButtonEvent { button, state, serial, time });
        p.frame(self);
    }
}

// ───────────── resizing tiles: dragging the split ─────────────

/// How much the master ratio changes per pixel dragged (in units of the screen
/// width): the split follows the pointer. With a centered master the window
/// grows on both sides, so it changes twice as fast, and the left side runs backwards.
pub fn split_factor(layout: Layout, _is_master: bool, pointer_left_of_center: bool) -> f64 {
    match layout {
        Layout::Center => {
            if pointer_left_of_center { -2.0 } else { 2.0 }
        }
        _ => 1.0,
    }
}

pub fn ratio_after_drag(initial: f32, factor: f64, dx: f64, width: f64) -> f32 {
    (initial as f64 + factor * dx / width).clamp(0.1, 0.9) as f32
}

pub struct TileGrab {
    pub start: GrabStartData<CryState>,
    pub ws: usize,
    pub initial: f32,
    pub width: f64,
    pub factor: f64,
}

impl PointerGrab<CryState> for TileGrab {
    fn motion(&mut self, data: &mut CryState, h: &mut PointerInnerHandle<'_, CryState>, _f: Option<(WlSurface, Point<f64, Logical>)>, e: &MotionEvent) {
        h.motion(data, None, e);
        let dx = e.location.x - self.start.location.x;
        let r = ratio_after_drag(self.initial, self.factor, dx, self.width);
        if let Some(ws) = data.workspaces.get_mut(self.ws) {
            if (ws.ratio - r).abs() > 0.001 {
                ws.ratio = r;
                data.arrange();
            }
        }
    }
    fn relative_motion(&mut self, data: &mut CryState, h: &mut PointerInnerHandle<'_, CryState>, f: Option<(WlSurface, Point<f64, Logical>)>, e: &RelativeMotionEvent) {
        h.relative_motion(data, f, e);
    }
    fn button(&mut self, data: &mut CryState, h: &mut PointerInnerHandle<'_, CryState>, e: &ButtonEvent) {
        h.button(data, e);
        if !h.current_pressed().contains(&self.start.button) {
            h.unset_grab(self, data, e.serial, e.time, true);
        }
    }
    fn axis(&mut self, data: &mut CryState, h: &mut PointerInnerHandle<'_, CryState>, d: AxisFrame) {
        h.axis(data, d)
    }
    fn frame(&mut self, data: &mut CryState, h: &mut PointerInnerHandle<'_, CryState>) {
        h.frame(data)
    }
    fn gesture_swipe_begin(&mut self, d: &mut CryState, h: &mut PointerInnerHandle<'_, CryState>, e: &GestureSwipeBeginEvent) {
        h.gesture_swipe_begin(d, e)
    }
    fn gesture_swipe_update(&mut self, d: &mut CryState, h: &mut PointerInnerHandle<'_, CryState>, e: &GestureSwipeUpdateEvent) {
        h.gesture_swipe_update(d, e)
    }
    fn gesture_swipe_end(&mut self, d: &mut CryState, h: &mut PointerInnerHandle<'_, CryState>, e: &GestureSwipeEndEvent) {
        h.gesture_swipe_end(d, e)
    }
    fn gesture_pinch_begin(&mut self, d: &mut CryState, h: &mut PointerInnerHandle<'_, CryState>, e: &GesturePinchBeginEvent) {
        h.gesture_pinch_begin(d, e)
    }
    fn gesture_pinch_update(&mut self, d: &mut CryState, h: &mut PointerInnerHandle<'_, CryState>, e: &GesturePinchUpdateEvent) {
        h.gesture_pinch_update(d, e)
    }
    fn gesture_pinch_end(&mut self, d: &mut CryState, h: &mut PointerInnerHandle<'_, CryState>, e: &GesturePinchEndEvent) {
        h.gesture_pinch_end(d, e)
    }
    fn gesture_hold_begin(&mut self, d: &mut CryState, h: &mut PointerInnerHandle<'_, CryState>, e: &GestureHoldBeginEvent) {
        h.gesture_hold_begin(d, e)
    }
    fn gesture_hold_end(&mut self, d: &mut CryState, h: &mut PointerInnerHandle<'_, CryState>, e: &GestureHoldEndEvent) {
        h.gesture_hold_end(d, e)
    }
    fn start_data(&self) -> &GrabStartData<CryState> {
        &self.start
    }
    fn unset(&mut self, data: &mut CryState) {
        data.grab_cursor = None;
    }
}

// ───────────── floating move / resize grab ─────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GrabMode {
    Move,
    Resize,
}

pub struct FloatGrab {
    pub start: GrabStartData<CryState>,
    pub window: Window,
    pub mode: GrabMode,
    pub initial: Rectangle<i32, Logical>,
}

impl PointerGrab<CryState> for FloatGrab {
    fn motion(&mut self, data: &mut CryState, h: &mut PointerInnerHandle<'_, CryState>, _f: Option<(WlSurface, Point<f64, Logical>)>, e: &MotionEvent) {
        h.motion(data, None, e);
        let delta = (e.location - self.start.location).to_i32_round::<i32>();
        let mut g = self.initial;
        match self.mode {
            GrabMode::Move => g.loc += delta,
            GrabMode::Resize => {
                g.size.w = (g.size.w + delta.x).max(80);
                g.size.h = (g.size.h + delta.y).max(60);
            }
        }
        {
            let mut d = wd(&self.window);
            d.float_geo = Some(g);
            d.anim_start = None;
            d.pos = g.loc.to_f64();
        }
        // Floating windows are kept inside their workspace's monitor, so when the
        // pointer crosses onto another monitor, hand the window to the workspace
        // shown there.
        if self.mode == GrabMode::Move {
            if let Some(o) = data.output_at(e.location) {
                let target = data.outputs[o].1;
                if data.ws_of(&self.window) != Some(target) {
                    data.move_window_to_ws(&self.window, target);
                }
            }
        }
        data.arrange();
    }
    fn relative_motion(&mut self, data: &mut CryState, h: &mut PointerInnerHandle<'_, CryState>, f: Option<(WlSurface, Point<f64, Logical>)>, e: &RelativeMotionEvent) {
        h.relative_motion(data, f, e);
    }
    fn button(&mut self, data: &mut CryState, h: &mut PointerInnerHandle<'_, CryState>, e: &ButtonEvent) {
        h.button(data, e);
        if !h.current_pressed().contains(&self.start.button) {
            h.unset_grab(self, data, e.serial, e.time, true);
        }
    }
    fn axis(&mut self, data: &mut CryState, h: &mut PointerInnerHandle<'_, CryState>, d: AxisFrame) {
        h.axis(data, d)
    }
    fn frame(&mut self, data: &mut CryState, h: &mut PointerInnerHandle<'_, CryState>) {
        h.frame(data)
    }
    fn gesture_swipe_begin(&mut self, d: &mut CryState, h: &mut PointerInnerHandle<'_, CryState>, e: &GestureSwipeBeginEvent) {
        h.gesture_swipe_begin(d, e)
    }
    fn gesture_swipe_update(&mut self, d: &mut CryState, h: &mut PointerInnerHandle<'_, CryState>, e: &GestureSwipeUpdateEvent) {
        h.gesture_swipe_update(d, e)
    }
    fn gesture_swipe_end(&mut self, d: &mut CryState, h: &mut PointerInnerHandle<'_, CryState>, e: &GestureSwipeEndEvent) {
        h.gesture_swipe_end(d, e)
    }
    fn gesture_pinch_begin(&mut self, d: &mut CryState, h: &mut PointerInnerHandle<'_, CryState>, e: &GesturePinchBeginEvent) {
        h.gesture_pinch_begin(d, e)
    }
    fn gesture_pinch_update(&mut self, d: &mut CryState, h: &mut PointerInnerHandle<'_, CryState>, e: &GesturePinchUpdateEvent) {
        h.gesture_pinch_update(d, e)
    }
    fn gesture_pinch_end(&mut self, d: &mut CryState, h: &mut PointerInnerHandle<'_, CryState>, e: &GesturePinchEndEvent) {
        h.gesture_pinch_end(d, e)
    }
    fn gesture_hold_begin(&mut self, d: &mut CryState, h: &mut PointerInnerHandle<'_, CryState>, e: &GestureHoldBeginEvent) {
        h.gesture_hold_begin(d, e)
    }
    fn gesture_hold_end(&mut self, d: &mut CryState, h: &mut PointerInnerHandle<'_, CryState>, e: &GestureHoldEndEvent) {
        h.gesture_hold_end(d, e)
    }
    fn start_data(&self) -> &GrabStartData<CryState> {
        &self.start
    }
    fn unset(&mut self, data: &mut CryState) {
        data.grab_cursor = None;
    }
}

#[cfg(test)]
mod tile_resize_tests {
    use super::*;
    #[test]
    fn split_follows_pointer() {
        // tile: dragging 192 px right on a 1920 px screen grows the master by 10 %
        let f = split_factor(Layout::Tile, true, false);
        assert!((ratio_after_drag(0.5, f, 192.0, 1920.0) - 0.6).abs() < 1e-5);
        // the same drag from a stack window moves the same split the same way
        let f = split_factor(Layout::Tile, false, true);
        assert!((ratio_after_drag(0.5, f, -192.0, 1920.0) - 0.4).abs() < 1e-5);
        // centered master: dragging its left edge left makes it wider, twice as fast
        let f = split_factor(Layout::Center, true, true);
        assert!((ratio_after_drag(0.5, f, -96.0, 1920.0) - 0.6).abs() < 1e-5);
        // clamped
        assert_eq!(ratio_after_drag(0.5, 1.0, 5000.0, 1920.0), 0.9);
        assert_eq!(ratio_after_drag(0.5, 1.0, -5000.0, 1920.0), 0.1);
    }
}
