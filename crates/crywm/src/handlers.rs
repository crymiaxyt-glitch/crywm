//! Wayland protocol handlers.

use std::os::fd::OwnedFd;
use smithay::{
    backend::{allocator::dmabuf::Dmabuf, renderer::utils::on_commit_buffer_handler},
    delegate_compositor, delegate_data_control, delegate_data_device, delegate_dmabuf, delegate_layer_shell,
    delegate_output, delegate_primary_selection, delegate_seat, delegate_shm, delegate_viewporter,
    delegate_xdg_decoration, delegate_xdg_shell,
    desktop::{
        find_popup_root_surface, get_popup_toplevel_coords, layer_map_for_output, LayerSurface, PopupKind,
        Window, WindowSurfaceType,
    },
    input::{
        pointer::{CursorImageStatus, Focus},
        Seat, SeatHandler, SeatState,
    },
    output::Output,
    reexports::{
        wayland_protocols::xdg::{decoration::zv1::server::zxdg_toplevel_decoration_v1::Mode as DecoMode, shell::server::xdg_toplevel},
        wayland_server::{
            protocol::{wl_buffer, wl_output, wl_seat, wl_surface::WlSurface},
            Client, Resource,
        },
    },
    utils::{Rectangle, Serial},
    wayland::{
        buffer::BufferHandler,
        compositor::{get_parent, is_sync_subsurface, with_states, CompositorClientState, CompositorHandler, CompositorState},
        dmabuf::{DmabufGlobal, DmabufHandler, DmabufState, ImportNotifier},
        output::OutputHandler,
        selection::{
            data_device::{set_data_device_focus, ClientDndGrabHandler, DataDeviceHandler, DataDeviceState, ServerDndGrabHandler},
            primary_selection::{set_primary_focus, PrimarySelectionHandler, PrimarySelectionState},
            wlr_data_control::{DataControlHandler, DataControlState},
            SelectionHandler, SelectionSource, SelectionTarget,
        },
        shell::{
            wlr_layer::{Layer, LayerSurface as WlrLayerSurface, LayerSurfaceData, WlrLayerShellHandler, WlrLayerShellState},
            xdg::{
                decoration::XdgDecorationHandler, PopupSurface, PositionerState, ToplevelSurface, XdgShellHandler,
                XdgShellState, XdgToplevelSurfaceData,
            },
        },
        shm::{ShmHandler, ShmState},
    },
};

use crate::{
    input::{FloatGrab, GrabMode},
    state::{wd, Backend, ClientState, CryState},
};

// ───────────── compositor ─────────────

impl CompositorHandler for CryState {
    fn compositor_state(&mut self) -> &mut CompositorState {
        &mut self.compositor_state
    }
    fn client_compositor_state<'a>(&self, client: &'a Client) -> &'a CompositorClientState {
        if let Some(x) = client.get_data::<smithay::xwayland::XWaylandClientData>() {
            return &x.compositor_state;
        }
        &client.get_data::<ClientState>().unwrap().compositor_state
    }

    fn commit(&mut self, surface: &WlSurface) {
        on_commit_buffer_handler::<Self>(surface);
        if !is_sync_subsurface(surface) {
            let mut root = surface.clone();
            while let Some(p) = get_parent(&root) {
                root = p;
            }
            if let Some(w) = self.window_for_surface(&root) {
                w.on_commit();
                if &root == surface {
                    self.toplevel_commit(&w);
                }
            }
        }
        self.popups.commit(surface);
        if let Some(PopupKind::Xdg(xdg)) = self.popups.find_popup(surface) {
            if !xdg.is_initial_configure_sent() {
                let _ = xdg.send_configure();
            }
        }
        self.layer_commit(surface);
        // tell apps the scale to draw at (sharp text at 125 % / 150 %)
        let mut root = surface.clone();
        while let Some(p) = get_parent(&root) {
            root = p;
        }
        let scale = self.scale_for(&root);
        smithay::wayland::compositor::with_states(&root, |st| {
            smithay::wayland::fractional_scale::with_fractional_scale(st, |fs| fs.set_preferred_scale(scale));
        });
        self.request_redraw();
    }
}

impl smithay::wayland::fractional_scale::FractionalScaleHandler for CryState {
    fn new_fractional_scale(&mut self, surface: WlSurface) {
        let scale = self.scale_for(&surface);
        smithay::wayland::compositor::with_states(&surface, |st| {
            smithay::wayland::fractional_scale::with_fractional_scale(st, |fs| fs.set_preferred_scale(scale));
        });
    }
}
smithay::delegate_fractional_scale!(CryState);

impl CryState {
    fn toplevel_commit(&mut self, w: &Window) {
        let Some(t) = w.toplevel() else { return };
        let initial_sent = with_states(t.wl_surface(), |s| {
            s.data_map.get::<XdgToplevelSurfaceData>().unwrap().lock().unwrap().initial_configure_sent
        });
        if !initial_sent {
            // first commit: decide floating now that app_id/size hints are known
            if self.should_float_pub(w) {
                wd(w).floating = true;
            }
            self.apply_rules(w);
            self.arrange();
            t.send_configure();
            return;
        }
        let size = w.geometry().size;
        let has_buffer = size.w > 0 && size.h > 0;
        let mut rearrange = false;
        let floating = wd(w).floating
            || self.ws_of(w).is_some_and(|i| self.workspaces[i].layout == crate::state::Layout::Float);
        let dialog = self.should_float_pub(w);
        {
            let mut d = wd(w);
            if has_buffer && d.opened.is_none() {
                let app = with_states(t.wl_surface(), |s| {
                    s.data_map.get::<XdgToplevelSurfaceData>().and_then(|d| d.lock().unwrap().app_id.clone())
                });
                tracing::info!("window opened: {} size {}x{} target {:?} pos {:?}", app.unwrap_or_default(), size.w, size.h, d.target, d.pos);
                d.opened = Some(std::time::Instant::now());
                if self.cfg.look.animations && self.cfg.look.open_animation == "slide" {
                    d.anim_from = d.target.loc.to_f64() + smithay::utils::Point::from((0.0, 60.0));
                    d.pos = d.anim_from;
                    d.anim_start = d.opened;
                }
                if self.cfg.look.animations {
                    self.animating = true;
                }
                rearrange = true;
            }
            // floating windows: remember the size the client picked
            if floating && has_buffer && d.float_geo.is_none() {
                rearrange = true;
            } else if let Some(g) = d.float_geo.as_mut() {
                if g.size != size && has_buffer && dialog {
                    g.size = size;
                    d.target.size = size;
                }
            }
        }
        if rearrange {
            self.arrange();
        }
    }

    pub fn apply_rules_pub(&mut self, w: &Window) {
        self.apply_rules(w);
    }

    fn apply_rules(&mut self, w: &Window) {
        let (app, title) = if let Some(x) = w.x11_surface() {
            (x.class().to_lowercase(), x.title().to_lowercase())
        } else {
            let Some(t) = w.toplevel() else { return };
            with_states(t.wl_surface(), |s| {
                let d = s.data_map.get::<XdgToplevelSurfaceData>().unwrap().lock().unwrap();
                (d.app_id.clone().unwrap_or_default().to_lowercase(), d.title.clone().unwrap_or_default().to_lowercase())
            })
        };
        let rules: Vec<_> = self
            .cfg
            .rules
            .iter()
            .filter(|r| {
                (!r.app_id.is_empty() || !r.title.is_empty())
                    && (r.app_id.is_empty() || app.contains(&r.app_id.to_lowercase()))
                    && (r.title.is_empty() || title.contains(&r.title.to_lowercase()))
            })
            .cloned()
            .collect();
        if rules.is_empty() {
            return;
        }
        tracing::info!("rules matched for '{app}': {}", rules.len());
        let mut move_to = None;
        {
            let mut d = wd(w);
            d.rules_applied = true;
            for r in &rules {
                if let Some(f) = r.float {
                    d.floating = f;
                }
                if let Some(f) = r.fullscreen {
                    d.fullscreen = f;
                }
                if let Some(o) = r.opacity {
                    d.opacity = Some(o.clamp(0.05, 1.0));
                }
                if let Some([sw, sh]) = r.size {
                    d.floating = true;
                    let g = self.output_geo(self.active_output).unwrap_or_default();
                    d.float_geo = Some(Rectangle::new(
                        g.loc + smithay::utils::Point::from(((g.size.w - sw) / 2, (g.size.h - sh) / 2)),
                        (sw, sh).into(),
                    ));
                }
                if let Some(ws) = r.workspace {
                    move_to = Some(ws.clamp(1, 9) - 1);
                }
            }
        }
        if let Some(n) = move_to.map(|n| self.ws_here(n)) {
            if let Some(cur) = self.ws_of(w) {
                if cur != n {
                    for ws in &mut self.workspaces {
                        ws.windows.retain(|x| x != w);
                        ws.float_stack.retain(|x| x != w);
                        if ws.focused.as_ref() == Some(w) {
                            ws.focused = None;
                        }
                    }
                    let t = &mut self.workspaces[n];
                    t.windows.push(w.clone());
                    t.float_stack.push(w.clone());
                    t.focused = Some(w.clone());
                    let f = self.workspaces[cur].windows.last().cloned();
                    self.workspaces[cur].focused = f.clone();
                    self.focus(f);
                }
            }
        }
    }

    pub fn should_float_pub(&self, w: &Window) -> bool {
        let Some(t) = w.toplevel() else { return false };
        if crate::state::is_setup_app(w) || t.parent().is_some() {
            return true;
        }
        with_states(t.wl_surface(), |s| {
            let mut c = s.cached_state.get::<smithay::wayland::shell::xdg::SurfaceCachedState>();
            let c = c.current();
            c.min_size.w > 0 && c.min_size == c.max_size
        })
    }

    fn layer_commit(&mut self, surface: &WlSurface) {
        let Some(output) = self
            .space
            .outputs()
            .find(|o| layer_map_for_output(o).layer_for_surface(surface, WindowSurfaceType::TOPLEVEL).is_some())
            .cloned()
        else {
            return;
        };
        let initial_sent = with_states(surface, |s| {
            s.data_map.get::<LayerSurfaceData>().unwrap().lock().unwrap().initial_configure_sent
        });
        let mut map = layer_map_for_output(&output);
        let before = map.non_exclusive_zone();
        map.arrange();
        let changed = map.non_exclusive_zone() != before;
        if !initial_sent {
            if let Some(l) = map.layer_for_surface(surface, WindowSurfaceType::TOPLEVEL) {
                l.layer_surface().send_configure();
            }
        }
        drop(map);
        // only re-tile when a bar actually changed the usable area
        if changed || !initial_sent {
            self.arrange();
        }
        self.update_layer_focus();
    }
}

impl BufferHandler for CryState {
    fn buffer_destroyed(&mut self, _buffer: &wl_buffer::WlBuffer) {}
}
impl ShmHandler for CryState {
    fn shm_state(&self) -> &ShmState {
        &self.shm_state
    }
}
delegate_compositor!(CryState);
delegate_shm!(CryState);
delegate_viewporter!(CryState);

// ───────────── xdg shell ─────────────

impl XdgShellHandler for CryState {
    fn xdg_shell_state(&mut self) -> &mut XdgShellState {
        &mut self.xdg_shell_state
    }

    fn new_toplevel(&mut self, surface: ToplevelSurface) {
        surface.with_pending_state(|s| s.decoration_mode = Some(DecoMode::ServerSide));
        let w = Window::new_wayland_window(surface);
        wd(&w).id = self.next_win_id;
        self.next_win_id += 1;
        self.add_window(w);
    }

    fn toplevel_destroyed(&mut self, surface: ToplevelSurface) {
        if let Some(w) = self.window_for_surface(surface.wl_surface()) {
            self.remove_window(&w);
        }
    }

    fn new_popup(&mut self, surface: PopupSurface, positioner: PositionerState) {
        surface.with_pending_state(|s| s.geometry = positioner.get_geometry());
        self.unconstrain_popup(&surface);
        let _ = self.popups.track_popup(PopupKind::Xdg(surface));
    }

    fn reposition_request(&mut self, surface: PopupSurface, positioner: PositionerState, token: u32) {
        surface.with_pending_state(|s| {
            s.geometry = positioner.get_geometry();
            s.positioner = positioner;
        });
        self.unconstrain_popup(&surface);
        surface.send_repositioned(token);
    }

    /// A menu wants the pointer and keyboard: clicking anywhere outside it
    /// (or pressing Escape in it) closes the whole popup chain.
    fn grab(&mut self, surface: PopupSurface, seat: wl_seat::WlSeat, serial: Serial) {
        use smithay::desktop::{PopupKeyboardGrab, PopupPointerGrab, PopupUngrabStrategy};
        use smithay::input::pointer::Focus;
        let Some(seat) = Seat::<CryState>::from_resource(&seat) else { return };
        let kind = PopupKind::Xdg(surface);
        let Ok(root) = find_popup_root_surface(&kind) else { return };
        let root = crate::xwayland::KbFocus::Wl(root);
        let Ok(mut grab) = self.popups.grab_popup(root, kind, &seat, serial) else { return };
        if let Some(kb) = seat.get_keyboard() {
            if kb.is_grabbed() && !(kb.has_grab(serial) || kb.has_grab(grab.previous_serial().unwrap_or(serial))) {
                grab.ungrab(PopupUngrabStrategy::All);
                return;
            }
            kb.set_focus(self, grab.current_grab(), serial);
            kb.set_grab(self, PopupKeyboardGrab::new(&grab), serial);
        }
        if let Some(ptr) = seat.get_pointer() {
            if ptr.is_grabbed() && !(ptr.has_grab(serial) || ptr.has_grab(grab.previous_serial().unwrap_or_else(|| grab.serial()))) {
                grab.ungrab(PopupUngrabStrategy::All);
                return;
            }
            ptr.set_grab(self, PopupPointerGrab::new(&grab), serial, Focus::Keep);
        }
    }

    fn move_request(&mut self, surface: ToplevelSurface, seat: wl_seat::WlSeat, serial: Serial) {
        self.client_grab(surface, seat, serial, GrabMode::Move);
    }

    fn resize_request(&mut self, surface: ToplevelSurface, seat: wl_seat::WlSeat, serial: Serial, _edges: xdg_toplevel::ResizeEdge) {
        self.client_grab(surface, seat, serial, GrabMode::Resize);
    }

    fn fullscreen_request(&mut self, surface: ToplevelSurface, _output: Option<wl_output::WlOutput>) {
        if let Some(w) = self.window_for_surface(surface.wl_surface()) {
            wd(&w).fullscreen = true;
            self.arrange();
        } else {
            surface.send_configure();
        }
    }

    fn unfullscreen_request(&mut self, surface: ToplevelSurface) {
        if let Some(w) = self.window_for_surface(surface.wl_surface()) {
            wd(&w).fullscreen = false;
            self.arrange();
        }
    }

    fn maximize_request(&mut self, surface: ToplevelSurface) {
        if surface.is_initial_configure_sent() {
            surface.send_configure();
        }
    }
}
delegate_xdg_shell!(CryState);

impl CryState {
    fn client_grab(&mut self, surface: ToplevelSurface, seat: wl_seat::WlSeat, serial: Serial, mode: GrabMode) {
        let Some(seat) = Seat::<CryState>::from_resource(&seat) else { return };
        let Some(w) = self.window_for_surface(surface.wl_surface()) else { return };
        let pointer = seat.get_pointer().unwrap();
        if !pointer.has_grab(serial) {
            return;
        }
        let Some(start) = pointer.grab_start_data() else { return };
        if !start.focus.as_ref().is_some_and(|(f, _)| f.id().same_client_as(&surface.wl_surface().id())) {
            return;
        }
        let ws = self.ws_of(&w).unwrap_or(0);
        if !(wd(&w).floating || self.workspaces[ws].layout == crate::state::Layout::Float) {
            return;
        }
        let geo = wd(&w).target;
        pointer.set_grab(self, FloatGrab { start, window: w, mode, initial: geo }, serial, Focus::Clear);
    }

    fn unconstrain_popup(&self, popup: &PopupSurface) {
        let Ok(root) = find_popup_root_surface(&PopupKind::Xdg(popup.clone())) else { return };
        let Some(w) = self.window_for_surface(&root) else { return };
        let Some(wg) = self.space.element_geometry(&w) else { return };
        let og = self
            .space
            .outputs_for_element(&w)
            .first()
            .and_then(|o| self.space.output_geometry(o))
            .or_else(|| self.output_geo(self.active_output))
            .unwrap_or(wg);
        let mut target = og;
        target.loc -= get_popup_toplevel_coords(&PopupKind::Xdg(popup.clone()));
        target.loc -= wg.loc;
        popup.with_pending_state(|s| s.geometry = s.positioner.get_unconstrained_geometry(target));
    }
}

// ───────────── decorations: always server side (we draw the borders) ─────────────

impl XdgDecorationHandler for CryState {
    fn new_decoration(&mut self, toplevel: ToplevelSurface) {
        toplevel.with_pending_state(|s| s.decoration_mode = Some(DecoMode::ServerSide));
    }
    fn request_mode(&mut self, toplevel: ToplevelSurface, _mode: DecoMode) {
        toplevel.with_pending_state(|s| s.decoration_mode = Some(DecoMode::ServerSide));
        if toplevel.is_initial_configure_sent() {
            toplevel.send_pending_configure();
        }
    }
    fn unset_mode(&mut self, toplevel: ToplevelSurface) {
        toplevel.with_pending_state(|s| s.decoration_mode = Some(DecoMode::ServerSide));
        if toplevel.is_initial_configure_sent() {
            toplevel.send_pending_configure();
        }
    }
}
delegate_xdg_decoration!(CryState);

// ───────────── layer shell (bars, launchers, wallpapers) ─────────────

impl WlrLayerShellHandler for CryState {
    fn shell_state(&mut self) -> &mut WlrLayerShellState {
        &mut self.layer_shell_state
    }

    fn new_layer_surface(&mut self, surface: WlrLayerSurface, output: Option<wl_output::WlOutput>, _layer: Layer, namespace: String) {
        let output = output
            .as_ref()
            .and_then(Output::from_resource)
            .or_else(|| self.outputs.get(self.active_output).map(|(o, _)| o.clone()));
        let Some(output) = output else {
            surface.send_close();
            return;
        };
        let mut map = layer_map_for_output(&output);
        if let Err(e) = map.map_layer(&LayerSurface::new(surface, namespace)) {
            tracing::warn!("failed to map layer surface: {e}");
        }
    }

    fn layer_destroyed(&mut self, surface: WlrLayerSurface) {
        let found = self.space.outputs().find_map(|o| {
            let map = layer_map_for_output(o);
            let found = map.layers().find(|l| l.layer_surface() == &surface).cloned();
            found.map(|l| (o.clone(), l))
        });
        if let Some((o, l)) = found {
            layer_map_for_output(&o).unmap_layer(&l);
        }
        self.arrange();
        self.update_layer_focus();
    }
}
delegate_layer_shell!(CryState);

// ───────────── seat & selections ─────────────

impl SeatHandler for CryState {
    type KeyboardFocus = crate::xwayland::KbFocus;
    type PointerFocus = WlSurface;
    type TouchFocus = WlSurface;

    fn seat_state(&mut self) -> &mut SeatState<CryState> {
        &mut self.seat_state
    }

    fn cursor_image(&mut self, _seat: &Seat<Self>, image: CursorImageStatus) {
        self.cursor_status = image;
        self.request_redraw();
    }

    fn focus_changed(&mut self, seat: &Seat<Self>, focused: Option<&crate::xwayland::KbFocus>) {
        use smithay::wayland::seat::WaylandFocus;
        let client = focused.and_then(|f| f.wl_surface()).and_then(|s| self.dh.get_client(s.id()).ok());
        set_data_device_focus(&self.dh, seat, client.clone());
        set_primary_focus(&self.dh, seat, client);
    }
}
delegate_seat!(CryState);

// wp_cursor_shape: clients ask for "pointer", "text", ... and we draw it from the theme
impl smithay::wayland::tablet_manager::TabletSeatHandler for CryState {}
smithay::delegate_cursor_shape!(CryState);

impl SelectionHandler for CryState {
    type SelectionUserData = crate::capture::Clip;

    /// A Wayland app copied something: offer it to X11 apps too.
    fn new_selection(&mut self, ty: SelectionTarget, source: Option<SelectionSource>, _seat: Seat<Self>) {
        if let Some(xwm) = self.xwm.as_mut() {
            crate::xwayland::offer_selection(xwm, ty, source.map(|s| s.mime_types()));
        }
    }

    /// A Wayland app pastes what crywm or an X11 app holds.
    fn send_selection(&mut self, ty: SelectionTarget, mime_type: String, fd: OwnedFd, _seat: Seat<Self>, user_data: &crate::capture::Clip) {
        match user_data {
            crate::capture::Clip::Data(d) => crate::capture::write_to_fd(fd, d.clone()),
            crate::capture::Clip::X11 => {
                if let Some(xwm) = self.xwm.as_mut() {
                    if let Err(e) = xwm.send_selection(ty, mime_type, fd, self.lh.clone()) {
                        tracing::warn!("x11 paste: {e:?}");
                    }
                }
            }
        }
    }
}
impl DataDeviceHandler for CryState {
    fn data_device_state(&self) -> &DataDeviceState {
        &self.data_device_state
    }
}
impl ClientDndGrabHandler for CryState {}
impl ServerDndGrabHandler for CryState {}
delegate_data_device!(CryState);

impl PrimarySelectionHandler for CryState {
    fn primary_selection_state(&self) -> &PrimarySelectionState {
        &self.primary_selection_state
    }
}
delegate_primary_selection!(CryState);

impl DataControlHandler for CryState {
    fn data_control_state(&self) -> &DataControlState {
        &self.data_control_state
    }
}
delegate_data_control!(CryState);

impl OutputHandler for CryState {}
delegate_output!(CryState);

// ───────────── dmabuf (GPU clients: browsers, kitty, games) ─────────────

impl DmabufHandler for CryState {
    fn dmabuf_state(&mut self) -> &mut DmabufState {
        &mut self.dmabuf.as_mut().unwrap().0
    }

    fn dmabuf_imported(&mut self, _global: &DmabufGlobal, dmabuf: Dmabuf, notifier: ImportNotifier) {
        use smithay::backend::renderer::ImportDma;
        let ok = match &mut self.backend {
            Backend::Winit(w) => w.backend.renderer().import_dmabuf(&dmabuf, None).is_ok(),
            Backend::Udev(u) => u.renderer.import_dmabuf(&dmabuf, None).is_ok(),
            Backend::Headless(h) => h.renderer.import_dmabuf(&dmabuf, None).is_ok(),
            Backend::None => false,
        };
        if ok {
            let _ = notifier.successful::<CryState>();
        } else {
            notifier.failed();
        }
    }
}
delegate_dmabuf!(CryState);
