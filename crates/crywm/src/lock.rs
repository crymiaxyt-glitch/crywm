//! ext-session-lock: while locked, only the lock client's surfaces are drawn
//! or get input. If the lock client dies the screen stays black and locked;
//! any key starts a new locker.

use crate::state::CryState;
use smithay::{
    delegate_session_lock,
    desktop::{utils::under_from_surface_tree, WindowSurfaceType},
    output::Output,
    reexports::{
        wayland_protocols::ext::session_lock::v1::server::ext_session_lock_v1::ExtSessionLockV1,
        wayland_server::{protocol::{wl_output::WlOutput, wl_surface::WlSurface}, Resource},
    },
    utils::{Logical, Point, SERIAL_COUNTER},
    wayland::session_lock::{LockSurface, SessionLockHandler, SessionLockManagerState, SessionLocker},
};
use smithay::{
    delegate_idle_inhibit, delegate_idle_notify,
    wayland::{
        idle_inhibit::IdleInhibitHandler,
        idle_notify::{IdleNotifierHandler, IdleNotifierState},
    },
};
use std::{collections::HashSet, time::Instant};

// ───────────── idle: ext-idle-notify (swayidle etc.) + idle-inhibit ─────────────

impl IdleNotifierHandler for CryState {
    fn idle_notifier_state(&mut self) -> &mut IdleNotifierState<Self> {
        &mut self.idle_notifier
    }
}
delegate_idle_notify!(CryState);

impl IdleInhibitHandler for CryState {
    fn inhibit(&mut self, surface: WlSurface) {
        if !self.inhibitors.contains(&surface) {
            self.inhibitors.push(surface);
        }
        self.idle_notifier.set_is_inhibited(true);
    }
    fn uninhibit(&mut self, surface: WlSurface) {
        self.inhibitors.retain(|s| s != &surface);
        let on = !self.inhibitors.is_empty();
        self.idle_notifier.set_is_inhibited(on);
    }
}
delegate_idle_inhibit!(CryState);

pub struct Locked {
    /// confirmation we still owe the client (sent once every output showed a locked frame)
    pub locker: Option<SessionLocker>,
    /// the lock object of the client that holds the lock
    pub holder: Option<ExtSessionLockV1>,
    pub surfaces: Vec<(Output, LockSurface)>,
    /// outputs that have drawn at least one locked frame
    pub drawn: HashSet<String>,
    /// unlock_and_destroy arrived; checked after the dispatch (see `after_dispatch`)
    pub unlock_requested: bool,
    pub last_spawn: Option<Instant>,
    /// when the current locker asked (for the confirmation fallback)
    pub since: Instant,
}

impl SessionLockHandler for CryState {
    fn lock_state(&mut self) -> &mut SessionLockManagerState {
        &mut self.session_lock_state
    }

    fn lock(&mut self, confirmation: SessionLocker) {
        let obj = confirmation.ext_session_lock().clone();
        match &mut self.locked {
            // someone already holds the lock: refuse (dropping the locker sends `finished`)
            Some(l) if l.holder.as_ref().is_some_and(|h| h.is_alive()) => {
                tracing::warn!("session lock refused: already locked");
                drop(confirmation);
            }
            // the previous locker died; the screen has been black since — take over
            Some(l) => {
                tracing::info!("new lock client took over");
                l.holder = Some(obj);
                l.surfaces.clear();
                // a stale, never-confirmed locker from the dead client would block unlocking;
                // confirm the new one once every output has drawn a locked frame
                l.locker = Some(confirmation);
                l.drawn.clear();
                l.since = Instant::now();
            }
            None => {
                tracing::info!("session locked");
                self.locked = Some(Locked {
                    locker: Some(confirmation),
                    holder: Some(obj),
                    surfaces: vec![],
                    drawn: HashSet::new(),
                    unlock_requested: false,
                    last_spawn: None,
                    since: Instant::now(),
                });
                self.start_lock();
            }
        }
        self.request_redraw();
    }

    fn unlock(&mut self) {
        // smithay also calls this for a client that unlocks a lock it never got
        // (after posting a protocol error), so only note it here
        if let Some(l) = &mut self.locked {
            l.unlock_requested = true;
        }
    }

    fn new_surface(&mut self, surface: LockSurface, output: WlOutput) {
        let Some(o) = Output::from_resource(&output) else { return };
        let Some(g) = self.space.output_geometry(&o) else { return };
        // smithay sends the configure right after this returns
        surface.with_pending_state(|s| s.size = Some((g.size.w.max(1) as u32, g.size.h.max(1) as u32).into()));
        if let Some(l) = &mut self.locked {
            l.surfaces.retain(|(x, s)| x != &o && s.alive());
            l.surfaces.push((o, surface));
        }
        self.lock_focus();
        self.request_redraw();
    }
}
delegate_session_lock!(CryState);

impl CryState {
    fn start_lock(&mut self) {
        let serial = SERIAL_COUNTER.next_serial();
        let p = self.seat.get_pointer().unwrap();
        if p.is_grabbed() {
            p.unset_grab(self, serial, 0);
        }
        self.grab_cursor = None;
        // the last client's cursor surface could show anything; the lock screen sets its own
        self.cursor_status = smithay::input::pointer::CursorImageStatus::default_named();
        let kb = self.seat.get_keyboard().unwrap();
        if kb.is_grabbed() {
            kb.unset_grab(self);
        }
        kb.set_focus(self, None, serial);
        // drop pointer focus from whatever window was under it
        let pos = self.pointer_pos;
        p.motion(self, None, &smithay::input::pointer::MotionEvent { location: pos, serial, time: 0 });
        p.frame(self);
    }

    pub fn lock_surface(&self, o: &Output) -> Option<&LockSurface> {
        self.locked.as_ref()?.surfaces.iter().find(|(x, s)| x == o && s.alive()).map(|(_, s)| s)
    }

    /// Keyboard to the lock surface on the active output (or any).
    pub fn lock_focus(&mut self) {
        let Some(l) = &self.locked else { return };
        let active = self.outputs.get(self.active_output).map(|o| o.0.clone());
        let want: Option<WlSurface> = l
            .surfaces
            .iter()
            .filter(|(_, s)| s.alive())
            .find(|(o, _)| Some(o) == active.as_ref())
            .or_else(|| l.surfaces.iter().find(|(_, s)| s.alive()))
            .map(|(_, s)| s.wl_surface().clone());
        let kb = self.seat.get_keyboard().unwrap();
        let want = want.map(crate::xwayland::KbFocus::Wl);
        if kb.current_focus() != want {
            kb.set_focus(self, want, SERIAL_COUNTER.next_serial());
        }
    }

    /// Hit-test while locked: only the lock surface of that output.
    pub fn lock_surface_under(&self, oi: usize, pos: Point<f64, Logical>) -> Option<(WlSurface, Point<f64, Logical>)> {
        let (o, _) = self.outputs.get(oi)?;
        let og = self.space.output_geometry(o)?;
        let s = self.lock_surface(o)?;
        under_from_surface_tree(s.wl_surface(), pos - og.loc.to_f64(), (0, 0), WindowSurfaceType::ALL).map(|(s, p)| (s, (p + og.loc).to_f64()))
    }

    /// Run after every client dispatch.
    pub fn lock_after_dispatch(&mut self) {
        let Some(l) = &mut self.locked else { return };
        if l.unlock_requested {
            l.unlock_requested = false;
            // the real holder destroys its lock object with unlock_and_destroy;
            // if it's still alive, the request came from somebody else
            if l.holder.as_ref().is_some_and(|h| h.is_alive()) {
                tracing::warn!("ignored an unlock from a client that doesn't hold the lock");
            } else if l.locker.is_some() {
                tracing::warn!("ignored an unlock before the lock was confirmed");
            } else {
                self.finish_unlock();
                return;
            }
        }
        // every output already renders black/lock-only; if one never draws (a stuck
        // monitor), still confirm so the lock screen can come up
        if l.locker.is_some() && l.since.elapsed().as_secs_f32() > 2.0 {
            let missing: Vec<String> = self.outputs.iter().map(|(o, _)| o.name()).filter(|n| !l.drawn.contains(n)).collect();
            tracing::warn!("confirming the lock although these outputs haven't drawn yet: {missing:?}");
            if let Some(c) = l.locker.take() {
                c.lock();
            }
        }
        // keep lock surfaces the size of their output
        for (o, s) in &l.surfaces {
            if let Some(g) = self.space.output_geometry(o) {
                let want = Some((g.size.w.max(1) as u32, g.size.h.max(1) as u32).into());
                if s.alive() && s.with_pending_state(|p| p.size) != want {
                    s.with_pending_state(|p| p.size = want);
                    s.send_configure();
                }
            }
        }
        self.lock_focus();
    }

    /// Called from rendering: this output now shows a locked frame.
    pub fn lock_drawn(&mut self, o: &Output) {
        let all: Vec<String> = self.outputs.iter().map(|(o, _)| o.name()).collect();
        let Some(l) = &mut self.locked else { return };
        l.drawn.insert(o.name());
        if l.locker.is_some() && all.iter().all(|n| l.drawn.contains(n)) {
            if let Some(c) = l.locker.take() {
                c.lock();
                tracing::info!("lock confirmed");
            }
        }
    }

    fn finish_unlock(&mut self) {
        tracing::info!("session unlocked");
        self.locked = None;
        self.layer_focus = None;
        self.update_layer_focus();
        if self.layer_focus.is_none() {
            let f = self.focused_window();
            self.focus(f);
        }
        let pos = self.pointer_pos;
        let under = self.surface_under(pos);
        let p = self.seat.get_pointer().unwrap();
        p.motion(self, under, &smithay::input::pointer::MotionEvent { location: pos, serial: SERIAL_COUNTER.next_serial(), time: 0 });
        p.frame(self);
        self.request_redraw();
    }

    /// Any input: tell idle watchers, restart our own idle clock.
    pub fn activity(&mut self) {
        self.last_activity = Instant::now();
        self.last_input = Instant::now();
        if self.blanked {
            self.unblank();
        }
        let seat = self.seat.clone();
        self.idle_notifier.notify_activity(&seat);
    }

    /// Every few seconds: lock after `lock_after_minutes` without input.
    pub fn idle_tick(&mut self) {
        self.inhibitors.retain(|s| s.is_alive());
        let inhibited = !self.inhibitors.is_empty();
        self.idle_notifier.set_is_inhibited(inhibited);
        let idle = self.last_input.elapsed().as_secs();
        if should_blank(self.cfg.general.screen_off_minutes, idle, inhibited, self.blanked) {
            tracing::info!("idle for {} s: screen off", idle);
            self.blank();
        }
        let m = self.cfg.general.lock_after_minutes;
        if m == 0 || inhibited || self.locked.is_some() {
            return;
        }
        if self.last_activity.elapsed().as_secs() >= m * 60 {
            tracing::info!("idle for {m} min: locking");
            self.last_activity = Instant::now();
            self.spawn_locker();
        }
    }

    /// Idle: switch every monitor off (DPMS). Rendering pauses until input.
    pub fn blank(&mut self) {
        self.blanked = true;
        if let crate::state::Backend::Udev(_) = &self.backend {
            crate::udev::blank(self);
        }
    }

    /// Input after idle: monitors back on, redraw, night light again.
    pub fn unblank(&mut self) {
        self.blanked = false;
        tracing::info!("input: screen on");
        if let crate::state::Backend::Udev(_) = &self.backend {
            crate::udev::unblank(self);
        }
        self.request_redraw();
    }

    /// Lock now (keybind / IPC / idle), or restart a dead locker.
    pub fn spawn_locker(&mut self) {
        if let Some(l) = &mut self.locked {
            let alive = l.holder.as_ref().is_some_and(|h| h.is_alive());
            if alive || l.last_spawn.is_some_and(|t| t.elapsed().as_secs() < 3) {
                return;
            }
            l.last_spawn = Some(Instant::now());
        }
        if crate::components::available("lock") {
            self.spawn(&crate::components::bin("lock").to_string_lossy());
        } else {
            tracing::warn!("lock: cry-lock is not installed");
        }
    }
}

/// Turn the monitors off now? (pure, so it can be tested without a screen)
pub fn should_blank(minutes: u64, idle_secs: u64, inhibited: bool, blanked: bool) -> bool {
    minutes > 0 && !inhibited && !blanked && idle_secs >= minutes * 60
}

#[cfg(test)]
mod tests {
    use super::should_blank;

    #[test]
    fn blank_rules() {
        assert!(!should_blank(0, 99_999, false, false), "0 = never");
        assert!(!should_blank(10, 599, false, false));
        assert!(should_blank(10, 600, false, false));
        assert!(!should_blank(10, 9_999, true, false), "video player holds it off");
        assert!(!should_blank(10, 9_999, false, true), "already off");
    }
}
