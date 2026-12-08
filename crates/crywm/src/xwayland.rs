//! XWayland: X11 apps as normal crywm windows.
//!
//! The X server starts on demand-free startup (when the Xwayland binary exists),
//! `DISPLAY` is handed to everything crywm spawns, and X11 toplevels go
//! through the same workspaces / layouts as Wayland ones. Override-redirect
//! windows (menus, tooltips, drag icons) are kept apart and drawn on top.

use std::{borrow::Cow, os::unix::io::OwnedFd, process::Stdio};

use smithay::{
    desktop::Window,
    input::{
        keyboard::{KeyboardTarget, KeysymHandle, ModifiersState},
        Seat,
    },
    reexports::{calloop::LoopHandle, wayland_server::protocol::wl_surface::WlSurface},
    utils::{IsAlive, Logical, Rectangle, Serial},
    wayland::{
        seat::WaylandFocus,
        selection::SelectionTarget,
        xwayland_shell::{XWaylandShellHandler, XWaylandShellState},
    },
    xwayland::{
        xwm::{Reorder, ResizeEdge, XwmId},
        X11Surface, X11Wm, XWayland, XWaylandEvent, XwmHandler,
    },
};

use crate::state::{wd, CryState};

// ───────────── keyboard focus: a Wayland surface or an X11 window ─────────────

/// X11 windows need the X input focus too (SetInputFocus / WM_TAKE_FOCUS),
/// which only `X11Surface`'s own `KeyboardTarget` does.
#[derive(Debug, Clone, PartialEq)]
pub enum KbFocus {
    Wl(WlSurface),
    X11(X11Surface),
}

impl From<WlSurface> for KbFocus {
    fn from(s: WlSurface) -> Self {
        KbFocus::Wl(s)
    }
}

impl From<smithay::desktop::PopupKind> for KbFocus {
    fn from(p: smithay::desktop::PopupKind) -> Self {
        KbFocus::Wl(p.wl_surface().clone())
    }
}

/// Popup grabs hand their keyboard targets to the pointer. They only ever
/// hold Wayland surfaces (popups and their Wayland parent), never X11 windows.
impl From<KbFocus> for WlSurface {
    fn from(f: KbFocus) -> Self {
        match f {
            KbFocus::Wl(s) => s,
            KbFocus::X11(x) => x.wl_surface().expect("popup grabs only involve Wayland surfaces"),
        }
    }
}

impl IsAlive for KbFocus {
    fn alive(&self) -> bool {
        match self {
            KbFocus::Wl(s) => s.alive(),
            KbFocus::X11(x) => x.alive(),
        }
    }
}

impl WaylandFocus for KbFocus {
    fn wl_surface(&self) -> Option<Cow<'_, WlSurface>> {
        match self {
            KbFocus::Wl(s) => Some(Cow::Borrowed(s)),
            KbFocus::X11(x) => x.wl_surface().map(Cow::Owned),
        }
    }
}

impl KeyboardTarget<CryState> for KbFocus {
    fn enter(&self, seat: &Seat<CryState>, data: &mut CryState, keys: Vec<KeysymHandle<'_>>, serial: Serial) {
        match self {
            KbFocus::Wl(s) => KeyboardTarget::enter(s, seat, data, keys, serial),
            KbFocus::X11(x) => KeyboardTarget::enter(x, seat, data, keys, serial),
        }
    }
    fn leave(&self, seat: &Seat<CryState>, data: &mut CryState, serial: Serial) {
        match self {
            KbFocus::Wl(s) => KeyboardTarget::leave(s, seat, data, serial),
            KbFocus::X11(x) => KeyboardTarget::leave(x, seat, data, serial),
        }
    }
    fn key(&self, seat: &Seat<CryState>, data: &mut CryState, key: KeysymHandle<'_>, state: smithay::backend::input::KeyState, serial: Serial, time: u32) {
        match self {
            KbFocus::Wl(s) => KeyboardTarget::key(s, seat, data, key, state, serial, time),
            KbFocus::X11(x) => KeyboardTarget::key(x, seat, data, key, state, serial, time),
        }
    }
    fn modifiers(&self, seat: &Seat<CryState>, data: &mut CryState, modifiers: ModifiersState, serial: Serial) {
        match self {
            KbFocus::Wl(s) => KeyboardTarget::modifiers(s, seat, data, modifiers, serial),
            KbFocus::X11(x) => KeyboardTarget::modifiers(x, seat, data, modifiers, serial),
        }
    }
}

/// Keyboard target for a window.
pub fn focus_target(w: &Window) -> Option<KbFocus> {
    if let Some(t) = w.toplevel() {
        return Some(KbFocus::Wl(t.wl_surface().clone()));
    }
    w.x11_surface().map(|x| KbFocus::X11(x.clone()))
}

// ───────────── starting the X server ─────────────

pub fn start(state: &mut CryState, lh: &LoopHandle<'static, CryState>) {
    if std::env::var_os("CRYWM_NO_XWAYLAND").is_some() {
        tracing::info!("XWayland disabled (CRYWM_NO_XWAYLAND)");
        return;
    }
    if !cry_common::which("Xwayland") {
        tracing::info!("Xwayland not installed: X11 apps won't run");
        return;
    }
    let (xwayland, client) = match XWayland::spawn(
        &state.dh,
        None,
        std::iter::empty::<(String, String)>(),
        true,
        Stdio::null(),
        Stdio::null(),
        |_| (),
    ) {
        Ok(x) => x,
        Err(e) => {
            tracing::warn!("couldn't start XWayland: {e}");
            return;
        }
    };
    state.xwayland_starting = true;
    let lh2 = lh.clone();
    let res = lh.insert_source(xwayland, move |event, _, state: &mut CryState| match event {
        XWaylandEvent::Ready { x11_socket, display_number } => {
            match X11Wm::start_wm(lh2.clone(), x11_socket, client.clone()) {
                Ok(mut wm) => {
                    // the root cursor X11 apps show when they don't pick one
                    if let Some(img) = x_cursor(&state.cfg.input.cursor_theme, state.cfg.input.cursor_size) {
                        let _ = wm.set_cursor(&img.pixels_rgba, (img.width as u16, img.height as u16).into(), (img.xhot as u16, img.yhot as u16).into());
                    }
                    state.xwm = Some(wm);
                    state.xdisplay = Some(display_number);
                    tracing::info!("XWayland ready on DISPLAY=:{display_number}");
                    if !matches!(state.backend, crate::state::Backend::Headless(_)) {
                        crate::export_dbus_env(&[&format!("DISPLAY=:{display_number}")]);
                    }
                }
                Err(e) => tracing::warn!("X11 window manager failed to start: {e}"),
            }
            state.run_autostart();
        }
        XWaylandEvent::Error => {
            tracing::warn!("XWayland crashed on startup");
            state.run_autostart();
        }
    });
    if let Err(e) = res {
        tracing::warn!("couldn't watch XWayland: {e}");
    }
}

fn x_cursor(theme: &str, size: u32) -> Option<xcursor::parser::Image> {
    let t = xcursor::CursorTheme::load(theme);
    let p = t.load_icon("left_ptr").or_else(|| t.load_icon("default"))?;
    let imgs = xcursor::parser::parse_xcursor(&std::fs::read(p).ok()?)?;
    imgs.into_iter().min_by_key(|i| (i.size as i32 - size as i32).abs())
}

// ───────────── window management ─────────────

impl CryState {
    pub fn window_for_x11(&self, x: &X11Surface) -> Option<Window> {
        self.workspaces.iter().flat_map(|ws| ws.windows.iter()).find(|w| w.x11_surface() == Some(x)).cloned()
    }

    fn drop_x11(&mut self, x: &X11Surface) {
        self.x11_or.retain(|w| w.x11_surface() != Some(x));
        if let Some(w) = self.window_for_x11(x) {
            self.remove_window(&w);
        }
        self.request_redraw();
    }

    /// Override-redirect window (menu, tooltip) under the pointer, topmost first.
    pub fn x11_or_under(&self, pos: smithay::utils::Point<f64, Logical>) -> Option<(WlSurface, smithay::utils::Point<f64, Logical>)> {
        for w in self.x11_or.iter().rev() {
            let Some(x) = w.x11_surface() else { continue };
            let g = x.geometry();
            if !g.to_f64().contains(pos) {
                continue;
            }
            if let Some((s, p)) = w.surface_under(pos - g.loc.to_f64(), smithay::desktop::WindowSurfaceType::ALL) {
                return Some((s, (p + g.loc).to_f64()));
            }
        }
        None
    }
}

impl XWaylandShellHandler for CryState {
    fn xwayland_shell_state(&mut self) -> &mut XWaylandShellState {
        &mut self.xwayland_shell_state
    }

    fn surface_associated(&mut self, _xwm: XwmId, _wl: WlSurface, x: X11Surface) {
        // a focused X11 window that had no surface yet: give it the keyboard now
        if let Some(w) = self.window_for_x11(&x) {
            if self.focused_window().as_ref() == Some(&w) {
                self.refocus = true;
            }
        }
    }
}
smithay::delegate_xwayland_shell!(CryState);

impl XwmHandler for CryState {
    fn xwm_state(&mut self, _xwm: XwmId) -> &mut X11Wm {
        self.xwm.as_mut().expect("xwm")
    }

    fn new_window(&mut self, _xwm: XwmId, _window: X11Surface) {}
    fn new_override_redirect_window(&mut self, _xwm: XwmId, _window: X11Surface) {}

    fn map_window_request(&mut self, _xwm: XwmId, x: X11Surface) {
        if self.window_for_x11(&x).is_some() {
            return;
        }
        if let Err(e) = x.set_mapped(true) {
            tracing::warn!("X11 map failed: {e}");
            return;
        }
        let w = Window::new_x11_window(x);
        {
            let mut d = wd(&w);
            d.id = self.next_win_id;
        }
        self.next_win_id += 1;
        if crate::state::x11_floats(&w) {
            wd(&w).floating = true;
        }
        self.add_window(w.clone());
        self.apply_rules_pub(&w);
        self.arrange();
    }

    fn mapped_override_redirect_window(&mut self, _xwm: XwmId, x: X11Surface) {
        if !self.x11_or.iter().any(|w| w.x11_surface() == Some(&x)) {
            self.x11_or.push(Window::new_x11_window(x));
        }
        self.request_redraw();
    }

    fn unmapped_window(&mut self, _xwm: XwmId, x: X11Surface) {
        self.drop_x11(&x);
        if !x.is_override_redirect() {
            let _ = x.set_mapped(false);
        }
    }

    fn destroyed_window(&mut self, _xwm: XwmId, x: X11Surface) {
        self.drop_x11(&x);
    }

    fn configure_request(&mut self, _xwm: XwmId, x: X11Surface, nx: Option<i32>, ny: Option<i32>, w: Option<u32>, h: Option<u32>, _reorder: Option<Reorder>) {
        let Some(win) = self.window_for_x11(&x) else {
            // not managed yet: let it have what it asks for
            let mut g = x.geometry();
            if let Some(v) = nx {
                g.loc.x = v;
            }
            if let Some(v) = ny {
                g.loc.y = v;
            }
            if let Some(v) = w {
                g.size.w = v as i32;
            }
            if let Some(v) = h {
                g.size.h = v as i32;
            }
            let _ = x.configure(g);
            return;
        };
        // managed: floating windows may resize themselves, tiled ones get
        // their tile again (always answer, or some apps wait forever)
        let floating = wd(&win).floating;
        if floating {
            let mut d = wd(&win);
            if let (Some(mut g), Some(w), Some(h)) = (d.float_geo, w, h) {
                g.size = (w as i32, h as i32).into();
                d.float_geo = Some(g);
            }
        }
        let target = wd(&win).target;
        if floating {
            self.arrange();
        } else {
            let _ = x.configure(target);
        }
    }

    fn configure_notify(&mut self, _xwm: XwmId, _x: X11Surface, _g: Rectangle<i32, Logical>, _above: Option<u32>) {
        // override-redirect windows are drawn at their own geometry each frame
        self.request_redraw();
    }

    fn resize_request(&mut self, _xwm: XwmId, x: X11Surface, button: u32, _edge: ResizeEdge) {
        if let Some(w) = self.window_for_x11(&x) {
            self.start_float_grab(w, crate::input::GrabMode::Resize, button);
        }
    }

    fn move_request(&mut self, _xwm: XwmId, x: X11Surface, button: u32) {
        if let Some(w) = self.window_for_x11(&x) {
            self.start_float_grab(w, crate::input::GrabMode::Move, button);
        }
    }

    fn fullscreen_request(&mut self, _xwm: XwmId, x: X11Surface) {
        if let Some(w) = self.window_for_x11(&x) {
            wd(&w).fullscreen = true;
            let _ = x.set_fullscreen(true);
            self.arrange();
        }
    }

    fn unfullscreen_request(&mut self, _xwm: XwmId, x: X11Surface) {
        if let Some(w) = self.window_for_x11(&x) {
            wd(&w).fullscreen = false;
            let _ = x.set_fullscreen(false);
            self.arrange();
        }
    }

    /// Only the focused X11 app may read the clipboard.
    fn allow_selection_access(&mut self, _xwm: XwmId, _selection: SelectionTarget) -> bool {
        matches!(self.seat.get_keyboard().and_then(|k| k.current_focus()), Some(KbFocus::X11(_)))
    }

    /// An X11 app pastes what a Wayland app (or crywm) holds.
    fn send_selection(&mut self, _xwm: XwmId, selection: SelectionTarget, mime_type: String, fd: OwnedFd) {
        use smithay::wayland::selection::{data_device, primary_selection};
        // crywm owns it (a screenshot or a colour): hand the bytes over itself
        let ours = match selection {
            SelectionTarget::Clipboard => data_device::current_data_device_selection_userdata(&self.seat).map(|c| c.clone()),
            SelectionTarget::Primary => primary_selection::current_primary_selection_userdata(&self.seat).map(|c| c.clone()),
        };
        if let Some(crate::capture::Clip::Data(d)) = ours {
            if d.mimes.contains(&mime_type) {
                crate::capture::write_to_fd(fd, d);
            }
            return;
        }
        let res = match selection {
            SelectionTarget::Clipboard => data_device::request_data_device_client_selection(&self.seat, mime_type, fd).map_err(|e| e.to_string()),
            SelectionTarget::Primary => primary_selection::request_primary_client_selection(&self.seat, mime_type, fd).map_err(|e| e.to_string()),
        };
        if let Err(e) = res {
            tracing::debug!("x11 paste: {e}");
        }
    }

    /// An X11 app copied something: offer it to Wayland apps.
    fn new_selection(&mut self, _xwm: XwmId, selection: SelectionTarget, mime_types: Vec<String>) {
        use smithay::wayland::selection::{data_device, primary_selection};
        match selection {
            SelectionTarget::Clipboard => data_device::set_data_device_selection(&self.dh, &self.seat, mime_types, crate::capture::Clip::X11),
            SelectionTarget::Primary => primary_selection::set_primary_selection(&self.dh, &self.seat, mime_types, crate::capture::Clip::X11),
        }
    }

    fn cleared_selection(&mut self, _xwm: XwmId, selection: SelectionTarget) {
        use smithay::wayland::selection::{data_device, primary_selection};
        match selection {
            SelectionTarget::Clipboard => {
                if matches!(data_device::current_data_device_selection_userdata(&self.seat).as_deref(), Some(crate::capture::Clip::X11)) {
                    data_device::clear_data_device_selection(&self.dh, &self.seat)
                }
            }
            SelectionTarget::Primary => {
                if matches!(primary_selection::current_primary_selection_userdata(&self.seat).as_deref(), Some(crate::capture::Clip::X11)) {
                    primary_selection::clear_primary_selection(&self.dh, &self.seat)
                }
            }
        }
    }
}

impl CryState {
    pub fn x11_close(w: &Window) -> bool {
        match w.x11_surface() {
            Some(x) => {
                let _ = x.close();
                true
            }
            None => false,
        }
    }
}

/// Tell Xwayland about a new clipboard owner. smithay queues the request but
/// doesn't flush it, so X11 apps would keep seeing the old (or no) owner until
/// some unrelated X traffic happens; an empty restack flushes it right away.
pub fn offer_selection(xwm: &mut smithay::xwayland::X11Wm, ty: smithay::wayland::selection::SelectionTarget, mimes: Option<Vec<String>>) {
    tracing::debug!("offering {ty:?} to X11: {mimes:?}");
    if let Err(e) = xwm.new_selection(ty, mimes) {
        tracing::warn!("x11 selection: {e:?}");
    }
    let _ = xwm.update_stacking_order_downwards(std::iter::empty::<&X11Surface>());
}
