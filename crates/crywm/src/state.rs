//! Core compositor state, workspaces and the layout engine.

use std::{
    cell::RefCell,
    collections::HashMap,
    ffi::OsString,
    sync::Arc,
    time::{Duration, Instant},
};

use smithay::{
    backend::{
        allocator::Fourcc,
        renderer::{element::memory::MemoryRenderBuffer, gles::element::PixelShaderElement},
    },
    desktop::{layer_map_for_output, PopupManager, Space, Window, WindowSurfaceType},
    input::{keyboard::XkbConfig, pointer::CursorImageStatus, Seat, SeatState},
    output::Output,
    reexports::{
        calloop::{
            channel::{channel, Event as ChannelEvent, Sender},
            generic::Generic,
            timer::{TimeoutAction, Timer},
            Interest, LoopHandle, LoopSignal, Mode, PostAction,
        },
        wayland_protocols::xdg::shell::server::xdg_toplevel,
        wayland_server::{
            backend::{ClientData, ClientId, DisconnectReason},
            protocol::wl_surface::WlSurface,
            Display, DisplayHandle,
        },
    },
    utils::{Logical, Point, Rectangle, Size, Transform, SERIAL_COUNTER},
    wayland::{
        compositor::{CompositorClientState, CompositorState},
        dmabuf::{DmabufGlobal, DmabufState},
        output::OutputManagerState,
        selection::{
            data_device::DataDeviceState, primary_selection::PrimarySelectionState,
            wlr_data_control::DataControlState,
        },
        shell::{
            wlr_layer::{KeyboardInteractivity, Layer as WlrLayer, WlrLayerShellState},
            xdg::{decoration::XdgDecorationState, XdgShellState},
        },
        shm::ShmState,
        socket::ListeningSocketSource,
        viewporter::ViewporterState,
    },
};

use crate::{
    config::Config,
    input::Bind,
    render::{Cursor, Shaders},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layout {
    Tile,
    Monocle,
    Float,
    Dwindle,
    Grid,
    Center,
}

impl Layout {
    pub fn parse(s: &str) -> Layout {
        match s {
            "monocle" => Layout::Monocle,
            "float" | "floating" => Layout::Float,
            "dwindle" | "spiral" => Layout::Dwindle,
            "grid" => Layout::Grid,
            "center" | "centered" => Layout::Center,
            _ => Layout::Tile,
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Layout::Tile => "tile",
            Layout::Monocle => "monocle",
            Layout::Float => "float",
            Layout::Dwindle => "dwindle",
            Layout::Grid => "grid",
            Layout::Center => "center",
        }
    }
    pub fn next(self) -> Layout {
        match self {
            Layout::Tile => Layout::Dwindle,
            Layout::Dwindle => Layout::Grid,
            Layout::Grid => Layout::Center,
            Layout::Center => Layout::Monocle,
            Layout::Monocle => Layout::Float,
            Layout::Float => Layout::Tile,
        }
    }
}

pub struct Workspace {
    /// tiling order; also holds floating windows
    pub windows: Vec<Window>,
    /// floating stacking order, bottom -> top
    pub float_stack: Vec<Window>,
    pub focused: Option<Window>,
    pub layout: Layout,
    pub ratio: f32,
    /// monitor that owns it ("" = not claimed yet / its monitor went away)
    pub output: String,
    /// 0..9 within its monitor
    pub num: usize,
}

/// Per-window bookkeeping, stored in `Window::user_data`.
#[derive(Default)]
pub struct WinData {
    /// stable id for IPC (dock, bar)
    pub id: u64,
    pub floating: bool,
    pub fullscreen: bool,
    pub float_geo: Option<Rectangle<i32, Logical>>,
    /// where the window content should be
    pub target: Rectangle<i32, Logical>,
    /// where it is drawn right now (animated)
    pub pos: Point<f64, Logical>,
    pub anim_from: Point<f64, Logical>,
    pub anim_start: Option<Instant>,
    pub opened: Option<Instant>,
    /// workspace-switch fade
    pub ws_fade: Option<Instant>,
    /// drawn without border/gaps/corners (smart gaps)
    pub bare: bool,
    /// per-window opacity from a rule
    pub opacity: Option<f32>,
    pub rules_applied: bool,
    pub border: Option<PixelShaderElement>,
    pub border_key: Option<(Rectangle<i32, Logical>, [u32; 12])>,
}

pub fn wd(w: &Window) -> std::cell::RefMut<'_, WinData> {
    w.user_data().insert_if_missing(|| RefCell::new(WinData::default()));
    w.user_data().get::<RefCell<WinData>>().unwrap().borrow_mut()
}

pub enum Backend {
    None,
    Winit(crate::winit::WinitData),
    Udev(crate::udev::UdevData),
    Headless(crate::headless::HeadlessData),
}

#[allow(dead_code)] // protocol globals must stay alive
pub struct CryState {
    pub idle_notifier: smithay::wayland::idle_notify::IdleNotifierState<CryState>,
    pub idle_inhibit_state: smithay::wayland::idle_inhibit::IdleInhibitManagerState,
    /// surfaces asking us not to go idle (video players)
    pub inhibitors: Vec<WlSurface>,
    pub last_activity: Instant,
    /// last input, for turning the screen off (the lock resets `last_activity`)
    pub last_input: Instant,
    /// monitors are off because of idle
    pub blanked: bool,
    /// touchpad swipe in progress that we own (workspace switch)
    pub swipe: Option<crate::gesture::Swipe>,
    /// Some = the session is locked (see lock.rs)
    pub locked: Option<crate::lock::Locked>,
    pub session_lock_state: smithay::wayland::session_lock::SessionLockManagerState,
    pub dh: DisplayHandle,
    pub lh: LoopHandle<'static, CryState>,
    pub signal: LoopSignal,
    pub start: Instant,
    pub socket: OsString,
    pub cfg: Config,
    pub binds: Vec<Bind>,

    pub space: Space<Window>,
    pub popups: PopupManager,

    pub compositor_state: CompositorState,
    pub xdg_shell_state: XdgShellState,
    pub xdg_decoration_state: XdgDecorationState,
    pub layer_shell_state: WlrLayerShellState,
    pub shm_state: ShmState,
    pub output_manager_state: OutputManagerState,
    pub seat_state: SeatState<CryState>,
    pub data_device_state: DataDeviceState,
    pub primary_selection_state: PrimarySelectionState,
    pub data_control_state: DataControlState,
    pub viewporter_state: ViewporterState,
    pub fractional_state: smithay::wayland::fractional_scale::FractionalScaleManagerState,
    pub dmabuf: Option<(DmabufState, DmabufGlobal)>,
    pub seat: Seat<CryState>,

    pub workspaces: Vec<Workspace>,
    /// output -> index of the workspace it shows
    pub outputs: Vec<(Output, usize)>,
    pub active_output: usize,
    pub xwayland_shell_state: smithay::wayland::xwayland_shell::XWaylandShellState,
    pub xwm: Option<smithay::xwayland::X11Wm>,
    /// X display number once XWayland is up (DISPLAY for spawned apps)
    pub xdisplay: Option<u32>,
    /// X11 override-redirect windows (menus, tooltips), drawn on top
    pub x11_or: Vec<Window>,
    /// re-send keyboard focus (an X11 window got its surface)
    pub refocus: bool,
    pub xwayland_starting: bool,
    pub pending_autostart: Option<Vec<String>>,
    /// workspace number each monitor showed when it was unplugged
    pub last_ws: std::collections::HashMap<String, usize>,
    /// every connected monitor, including ones switched off in the config
    /// (static info; position/enabled/workspace are filled in by `ipc_outputs`)
    pub monitors: Vec<cry_common::ipc::OutputInfo>,
    pub layer_focus: Option<WlSurface>,

    pub cursor_status: CursorImageStatus,
    /// themed cursors by shape, loaded on first use (wp_cursor_shape + our own grabs)
    pub named_cursors: std::collections::HashMap<smithay::input::pointer::CursorIcon, crate::render::Cursor>,
    /// shape shown during a compositor move/resize grab
    pub grab_cursor: Option<smithay::input::pointer::CursorIcon>,
    pub cursor_shape_state: smithay::wayland::cursor_shape::CursorShapeManagerState,
    pub ipc: crate::ipc::Ipc,
    pub components: crate::components::Supervisor,
    pub next_win_id: u64,
    pub cursor: Cursor,
    pub pointer_pos: Point<f64, Logical>,
    pub suppressed_keys: Vec<u32>,

    pub backend: Backend,
    pub shaders: Option<Shaders>,
    pub bg_elems: HashMap<String, PixelShaderElement>,
    pub animating: bool,

    pub wall_files: Vec<std::path::PathBuf>,
    pub wall_idx: usize,
    pub wall_bufs: HashMap<String, MemoryRenderBuffer>,
    pub wall_tx: Sender<Result<crate::wallpaper::Loaded, String>>,
    pub wall_changed: Instant,
    /// what we last asked each output to load (avoids duplicate decodes)
    pub wall_req: HashMap<String, (std::path::PathBuf, i32, i32)>,
    pub pending_shot: Option<std::path::PathBuf>,
    pub captures: Vec<crate::capture::CaptureReq>,
    /// screencopy frames waiting for pixels
    pub screencopy: Vec<crate::screencopy::Pending>,
    pub screencopy_timer: bool,
    pub night_on: bool,
    /// bumps on every redraw request; copy_with_damage waits for a change
    pub damage_seq: u64,
    pub copy_seq: std::collections::HashMap<String, u64>,
    pub recording: Option<crate::capture::Recording>,
    pub shot_started: Option<Instant>,
}

#[derive(Default)]
pub struct ClientState {
    pub compositor_state: CompositorClientState,
}
impl ClientData for ClientState {
    fn initialized(&self, _client_id: ClientId) {}
    fn disconnected(&self, _client_id: ClientId, _reason: DisconnectReason) {}
}

impl CryState {
    pub fn new(display: Display<CryState>, lh: LoopHandle<'static, CryState>, signal: LoopSignal, cfg: Config) -> Self {
        let dh = display.handle();

        let compositor_state = CompositorState::new::<Self>(&dh);
        let xdg_shell_state = XdgShellState::new::<Self>(&dh);
        let xwayland_shell_state = smithay::wayland::xwayland_shell::XWaylandShellState::new::<Self>(&dh);
        let cursor_shape_state = smithay::wayland::cursor_shape::CursorShapeManagerState::new::<CryState>(&dh);
        let xdg_decoration_state = XdgDecorationState::new::<Self>(&dh);
        let layer_shell_state = WlrLayerShellState::new::<Self>(&dh);
        let shm_state = ShmState::new::<Self>(&dh, vec![]);
        let output_manager_state = OutputManagerState::new_with_xdg_output::<Self>(&dh);
        let mut seat_state = SeatState::new();
        let data_device_state = DataDeviceState::new::<Self>(&dh);
        let primary_selection_state = PrimarySelectionState::new::<Self>(&dh);
        let data_control_state = DataControlState::new::<Self, _>(&dh, Some(&primary_selection_state), |_| true);
        let viewporter_state = ViewporterState::new::<Self>(&dh);
        crate::screencopy::init(&dh);
        let fractional_state = smithay::wayland::fractional_scale::FractionalScaleManagerState::new::<Self>(&dh);
        let session_lock_state = smithay::wayland::session_lock::SessionLockManagerState::new::<Self, _>(&dh, |_| true);
        let idle_notifier = smithay::wayland::idle_notify::IdleNotifierState::<Self>::new(&dh, lh.clone());
        let idle_inhibit_state = smithay::wayland::idle_inhibit::IdleInhibitManagerState::new::<Self>(&dh);

        let mut seat: Seat<Self> = seat_state.new_wl_seat(&dh, "seat0");
        let xkb = xkb_from_cfg(&cfg);
        seat.add_keyboard(xkb, cfg.input.repeat_delay, cfg.input.repeat_rate)
            .or_else(|e| {
                tracing::warn!("bad keyboard config ({e:?}), falling back to us");
                seat.add_keyboard(XkbConfig::default(), cfg.input.repeat_delay, cfg.input.repeat_rate)
            })
            .expect("failed to set up keyboard");
        seat.add_pointer();

        // wayland socket
        let source = ListeningSocketSource::new_auto().expect("failed to create wayland socket");
        let socket = source.socket_name().to_os_string();
        lh.insert_source(source, |stream, _, state| {
            if let Err(e) = state.dh.insert_client(stream, Arc::new(ClientState::default())) {
                tracing::warn!("client insert failed: {e}");
            }
        })
        .expect("socket source");
        lh.insert_source(Generic::new(display, Interest::READ, Mode::Level), |_, display, state| {
            // Safety: the display is never dropped while the loop runs
            unsafe {
                display.get_mut().dispatch_clients(state).unwrap();
            }
            state.lock_after_dispatch();
            Ok(PostAction::Continue)
        })
        .expect("display source");

        let layout = Layout::parse(&cfg.general.layout);
        let ratio = cfg.general.master_ratio.clamp(0.1, 0.9) as f32;
        let workspaces = (0..9)
            .map(|num| Workspace { windows: vec![], float_stack: vec![], focused: None, layout, ratio, output: String::new(), num })
            .collect();
        let cursor = Cursor::load(&cfg.input.cursor_theme, cfg.input.cursor_size);
        let binds = crate::input::parse_binds(&cfg);

        // wallpapers decode on worker threads and arrive here
        let (wall_tx, wall_rx) = channel::<Result<crate::wallpaper::Loaded, String>>();
        lh.insert_source(wall_rx, |ev, _, state| {
            if let ChannelEvent::Msg(res) = ev {
                match res {
                    Ok(l) => {
                        let full = Rectangle::from_size((l.w, l.h).into());
                        let buf = MemoryRenderBuffer::from_slice(&l.rgba, Fourcc::Abgr8888, (l.w, l.h), 1, Transform::Normal, Some(vec![full]));
                        state.wall_bufs.insert(l.output, buf);
                        state.request_redraw();
                    }
                    Err(e) => tracing::warn!("wallpaper: {e}"),
                }
            }
        })
        .expect("wallpaper channel");
        lh.insert_source(Timer::from_duration(Duration::from_secs(30)), |_, _, state| {
            let m = state.cfg.look.wallpaper_minutes;
            if m > 0 && state.wall_changed.elapsed() >= Duration::from_secs(m * 60) {
                state.next_wallpaper();
            }
            TimeoutAction::ToDuration(Duration::from_secs(30))
        })
        .expect("wallpaper timer");
        lh.insert_source(Timer::from_duration(Duration::from_secs(5)), |_, _, state| {
            state.idle_tick();
            TimeoutAction::ToDuration(Duration::from_secs(5))
        })
        .expect("idle timer");
        // live reload: watch the config file
        let mut last_mtime = std::fs::metadata(crate::config::config_path()).and_then(|m| m.modified()).ok();
        lh.insert_source(Timer::from_duration(Duration::from_millis(500)), move |_, _, state| {
            let m = std::fs::metadata(crate::config::config_path()).and_then(|m| m.modified()).ok();
            if m.is_some() && m != last_mtime {
                last_mtime = m;
                if state.cfg.general.auto_reload {
                    tracing::info!("config changed on disk, reloading");
                    state.reload_config();
                }
            }
            TimeoutAction::ToDuration(Duration::from_millis(500))
        })
        .expect("config watcher");
        let wall_files = crate::wallpaper::collect(&cfg.look.wallpaper);
        let seed = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.subsec_nanos()).unwrap_or(0) as usize;
        let wall_idx = if wall_files.is_empty() { 0 } else { seed % wall_files.len() };
        tracing::info!("{} wallpapers found in '{}'", wall_files.len(), cfg.look.wallpaper);

        CryState {
            dh,
            lh,
            signal,
            start: Instant::now(),
            socket,
            cfg,
            binds,
            space: Space::default(),
            popups: PopupManager::default(),
            compositor_state,
            xdg_shell_state,
            xdg_decoration_state,
            layer_shell_state,
            shm_state,
            output_manager_state,
            seat_state,
            data_device_state,
            primary_selection_state,
            data_control_state,
            viewporter_state,
            fractional_state,
            locked: None,
            session_lock_state,
            idle_notifier,
            idle_inhibit_state,
            inhibitors: vec![],
            last_activity: Instant::now(),
            last_input: Instant::now(),
            blanked: false,
            swipe: None,
            dmabuf: None,
            seat,
            workspaces,
            outputs: vec![],
            active_output: 0,
            last_ws: Default::default(),
            xwayland_shell_state,
            xwm: None,
            xdisplay: None,
            x11_or: vec![],
            refocus: false,
            xwayland_starting: false,
            pending_autostart: None,
            monitors: vec![],
            layer_focus: None,
            cursor_status: CursorImageStatus::default_named(),
            named_cursors: Default::default(),
            grab_cursor: None,
            cursor_shape_state,
            ipc: crate::ipc::Ipc::default(),
            components: crate::components::Supervisor::default(),
            next_win_id: 1,
            cursor,
            pointer_pos: (0.0, 0.0).into(),
            suppressed_keys: vec![],
            backend: Backend::None,
            shaders: None,
            bg_elems: HashMap::new(),
            animating: false,
            wall_files,
            wall_idx,
            wall_bufs: HashMap::new(),
            wall_tx,
            wall_changed: Instant::now(),
            wall_req: HashMap::new(),
            pending_shot: None,
            captures: vec![],
            screencopy: vec![],
            screencopy_timer: false,
            night_on: false,
            damage_seq: 1,
            copy_seq: Default::default(),
            recording: None,
            shot_started: None,
        }
    }

    // ───────────────────────── outputs ─────────────────────────

    /// Use the scale from [[monitors]] (1.0 when unset).
    pub fn apply_scale(&self, o: &Output) -> bool {
        let want = self.cfg.monitor(&o.name()).map(|m| m.scale).filter(|s| s.is_finite() && *s >= 0.5).unwrap_or(1.0).clamp(0.5, 4.0);
        // wayland scales come in 1/120 steps
        let want = (want * 120.0).round() / 120.0;
        if (o.current_scale().fractional_scale() - want).abs() > 1e-6 {
            let s = if want.fract() == 0.0 { smithay::output::Scale::Integer(want as i32) } else { smithay::output::Scale::Fractional(want) };
            o.change_current_state(None, None, Some(s), None);
            tracing::info!("{}: scale {want}", o.name());
            return true;
        }
        false
    }

    /// Tell every open window and panel its (new) scale, so apps that are
    /// idle redraw sharp right away instead of on their next commit.
    pub fn push_scales(&mut self) {
        let mut surfaces: Vec<WlSurface> = self.space.elements().filter_map(|w| smithay::wayland::seat::WaylandFocus::wl_surface(w).map(|s| s.into_owned())).collect();
        for (o, _) in &self.outputs {
            surfaces.extend(smithay::desktop::layer_map_for_output(o).layers().map(|l| l.wl_surface().clone()));
        }
        for s in surfaces {
            let scale = self.scale_for(&s);
            smithay::wayland::compositor::with_states(&s, |st| {
                smithay::wayland::fractional_scale::with_fractional_scale(st, |fs| fs.set_preferred_scale(scale));
            });
            if let Some(w) = self.window_for_surface(&s) {
                if let Some(t) = w.toplevel() {
                    // a configure makes the app redraw (and pick up the scale)
                    t.send_pending_configure();
                }
            }
        }
    }

    /// The scale a surface should draw at (its monitor's).
    pub fn scale_for(&self, root: &WlSurface) -> f64 {
        let out = self
            .window_for_surface(root)
            .and_then(|w| self.space.outputs_for_element(&w).into_iter().next())
            .or_else(|| self.outputs.iter().map(|(o, _)| o).find(|o| smithay::desktop::layer_map_for_output(o).layer_for_surface(root, smithay::desktop::WindowSurfaceType::TOPLEVEL).is_some()).cloned())
            .or_else(|| self.outputs.get(self.active_output).map(|(o, _)| o.clone()));
        out.map(|o| o.current_scale().fractional_scale()).unwrap_or(1.0)
    }

    pub fn add_output(&mut self, output: &Output) {
        if self.outputs.iter().any(|(o, _)| o == output) {
            return;
        }
        // backends without monitor info (nested/headless): describe it from the Output
        if !self.monitors.iter().any(|m| m.name == output.name()) {
            let p = output.physical_properties();
            let mode = output.current_mode().map(|m| cry_common::ipc::ModeInfo { w: m.size.w, h: m.size.h, refresh: m.refresh as u32, preferred: true });
            self.monitors.push(cry_common::ipc::OutputInfo {
                name: output.name(),
                make: p.make,
                model: p.model,
                width_mm: p.size.w,
                height_mm: p.size.h,
                modes: mode.into_iter().collect(),
                ..Default::default()
            });
        }
        // every monitor has its own 9 workspaces: ones it had before, else
        // unclaimed ones (startup / a monitor that left with nothing else
        // connected), else fresh ones
        let name = output.name();
        if !self.workspaces.iter().any(|w| w.output == name) {
            for num in 0..9 {
                if let Some(w) = self.workspaces.iter_mut().find(|w| w.output.is_empty() && w.num == num) {
                    w.output = name.clone();
                }
            }
        }
        for num in 0..9 {
            self.ws_index(&name, num);
        }
        // more unclaimed workspaces (several monitors left at once): fold them in
        let stray: Vec<usize> = (0..self.workspaces.len()).filter(|&i| self.workspaces[i].output.is_empty()).collect();
        for i in stray {
            let num = self.workspaces[i].num;
            let t = self.ws_index(&name, num);
            self.merge_ws(i, t);
        }
        let shown = self.last_ws.get(&name).copied().unwrap_or(0);
        let ws = self.ws_index(&name, shown);
        self.outputs.push((output.clone(), ws));
        let primary = self.cfg.monitor(&output.name()).is_some_and(|m| m.primary);
        let first = self.outputs.len() == 1;
        self.layout_outputs();
        if first || primary {
            self.active_output = self.outputs.len() - 1;
            if let Some(g) = self.space.output_geometry(output) {
                self.pointer_pos = (g.loc + Point::from((g.size.w / 2, g.size.h / 2))).to_f64();
            }
        }
        self.load_wallpapers();
        self.arrange();
    }

    /// Place monitors: configured positions first, the rest left to right
    /// after them. Keeps the pointer on a monitor.
    pub fn layout_outputs(&mut self) {
        let outs: Vec<Output> = self.outputs.iter().map(|(o, _)| o.clone()).collect();
        let mut changed = false;
        for o in &outs {
            changed |= self.apply_scale(o);
        }
        if changed {
            self.push_scales();
        }
        // logical size: the mode shrunk by the monitor's scale
        let size_of = |o: &Output| -> Size<i32, Logical> {
            let s = o.current_scale().fractional_scale();
            o.current_mode().map(|m| Size::from(((m.size.w as f64 / s).round() as i32, (m.size.h as f64 / s).round() as i32))).unwrap_or_else(|| Size::from((1920, 1080)))
        };
        let mut placed: Vec<Rectangle<i32, Logical>> = vec![];
        let mut auto = vec![];
        for o in &outs {
            match self.cfg.monitor(&o.name()).and_then(|m| m.position) {
                Some([x, y]) => {
                    let r = Rectangle::new(Point::from((x, y)), size_of(o));
                    // never let two monitors overlap: push it right of what it hits
                    if placed.iter().any(|p| p.overlaps(r)) {
                        auto.push(o.clone());
                    } else {
                        self.space.map_output(o, r.loc);
                        o.change_current_state(None, None, None, Some(r.loc));
                        placed.push(r);
                    }
                }
                None => auto.push(o.clone()),
            }
        }
        for o in auto {
            // in the top row (y = 0), right of whatever already sits in that row
            let size = size_of(&o);
            let x = placed
                .iter()
                .filter(|r| r.loc.y < size.h && r.loc.y + r.size.h > 0)
                .map(|r| r.loc.x + r.size.w)
                .max()
                .unwrap_or(0);
            let mut r = Rectangle::new(Point::from((x, 0)), size);
            while placed.iter().any(|p| p.overlaps(r)) {
                r.loc.x = placed.iter().filter(|p| p.overlaps(r)).map(|p| p.loc.x + p.size.w).max().unwrap_or(r.loc.x + 1);
            }
            self.space.map_output(&o, r.loc);
            o.change_current_state(None, None, None, Some(r.loc));
            placed.push(r);
        }
        if !outs.is_empty() && self.output_at(self.pointer_pos).is_none() {
            let i = self.active_output.min(outs.len() - 1);
            if let Some(g) = self.output_geo(i) {
                self.pointer_pos = (g.loc + Point::from((g.size.w / 2, g.size.h / 2))).to_f64();
            }
        }
        self.bg_elems.clear();
        self.arrange();
        self.request_redraw();
    }

    /// Apply `[[monitors]]` (enable/disable, mode, position) to the backend.
    pub fn apply_monitors(&mut self) {
        match &self.backend {
            Backend::Udev(_) => crate::udev::scan_connectors(self, false),
            Backend::Headless(_) => crate::headless::apply_monitors(self),
            _ => self.layout_outputs(),
        }
        self.load_wallpapers();
    }

    /// All connected monitors with their live state, for IPC / the settings app.
    pub fn ipc_outputs(&self) -> Vec<cry_common::ipc::OutputInfo> {
        self.monitors
            .iter()
            .map(|m| {
                let mut m = m.clone();
                m.primary = self.cfg.monitor(&m.name).is_some_and(|c| c.primary);
                if let Some((o, ws)) = self.outputs.iter().find(|(o, _)| o.name() == m.name) {
                    m.enabled = true;
                    m.workspace = self.workspaces[*ws].num + 1;
                    if let Some(g) = self.space.output_geometry(o) {
                        m.position = [g.loc.x, g.loc.y];
                    }
                    m.scale = o.current_scale().fractional_scale();
                    if let Some(cur) = o.current_mode() {
                        m.current = m
                            .modes
                            .iter()
                            .find(|x| x.w == cur.size.w && x.h == cur.size.h && x.refresh == cur.refresh as u32)
                            .copied()
                            .or(Some(cry_common::ipc::ModeInfo { w: cur.size.w, h: cur.size.h, refresh: cur.refresh as u32, preferred: false }));
                    }
                } else {
                    m.enabled = false;
                    m.workspace = 0;
                    m.position = self.cfg.monitor(&m.name).and_then(|c| c.position).unwrap_or_default();
                }
                m
            })
            .collect()
    }

    /// (Re)load the current wallpaper for every output.
    pub fn load_wallpapers(&mut self) {
        self.wall_changed = Instant::now();
        let Some(path) = self.wall_files.get(self.wall_idx).cloned() else {
            self.wall_bufs.clear();
            self.request_redraw();
            return;
        };
        let _ = std::fs::write(cry_common::ipc::wallpaper_note(), path.to_string_lossy().as_bytes());
        for (o, _) in &self.outputs {
            let Some(mode) = o.current_mode() else { continue };
            let req = (path.clone(), mode.size.w, mode.size.h);
            if self.wall_req.get(&o.name()) == Some(&req) {
                continue;
            }
            tracing::info!("wallpaper for {}: {}", o.name(), path.display());
            self.wall_req.insert(o.name(), req);
            crate::wallpaper::load_async(self.wall_tx.clone(), path.clone(), o.name(), mode.size.w, mode.size.h);
        }
    }

    pub fn next_wallpaper(&mut self) {
        if self.wall_files.is_empty() {
            tracing::info!("no wallpapers yet — run: crywm --wallpapers");
            return;
        }
        self.wall_idx = (self.wall_idx + 1) % self.wall_files.len();
        self.load_wallpapers();
    }

    pub fn remove_output(&mut self, output: &Output) {
        self.space.unmap_output(output);
        let name = output.name();
        if let Some((_, ws)) = self.outputs.iter().find(|(o, _)| o == output) {
            self.last_ws.insert(name.clone(), self.workspaces[*ws].num);
        }
        self.outputs.retain(|(o, _)| o != output);
        // its windows move to the same-numbered workspaces of a monitor
        // that's still here (or wait unclaimed for the next one)
        let to = self.outputs.get(self.active_output.min(self.outputs.len().saturating_sub(1))).map(|(o, _)| o.name());
        let mine: Vec<usize> = (0..self.workspaces.len()).filter(|&i| self.workspaces[i].output == name).collect();
        for i in mine {
            match &to {
                Some(to) => {
                    let t = self.ws_index(to, self.workspaces[i].num);
                    self.merge_ws(i, t);
                }
                None => self.workspaces[i].output.clear(),
            }
        }
        self.bg_elems.remove(&output.name());
        self.active_output = self.active_output.min(self.outputs.len().saturating_sub(1));
        self.layout_outputs();
    }

    pub fn output_geo(&self, idx: usize) -> Option<Rectangle<i32, Logical>> {
        self.outputs.get(idx).and_then(|(o, _)| self.space.output_geometry(o))
    }

    pub fn output_at(&self, pos: Point<f64, Logical>) -> Option<usize> {
        self.outputs
            .iter()
            .position(|(o, _)| self.space.output_geometry(o).is_some_and(|g| g.to_f64().contains(pos)))
    }

    /// Global index of workspace `num` (0..9) of monitor `output`, made if missing.
    pub fn ws_index(&mut self, output: &str, num: usize) -> usize {
        let num = num.min(8);
        if let Some(i) = self.workspaces.iter().position(|w| w.output == output && w.num == num) {
            return i;
        }
        let layout = Layout::parse(&self.cfg.general.layout);
        let ratio = self.cfg.general.master_ratio.clamp(0.1, 0.9) as f32;
        self.workspaces.push(Workspace { windows: vec![], float_stack: vec![], focused: None, layout, ratio, output: output.to_string(), num });
        self.workspaces.len() - 1
    }

    /// Workspace `num` on the focused monitor.
    pub fn ws_here(&mut self, num: usize) -> usize {
        match self.outputs.get(self.active_output).map(|(o, _)| o.name()) {
            Some(n) => self.ws_index(&n, num),
            None => self.workspaces.iter().position(|w| w.num == num).unwrap_or(0),
        }
    }

    /// Move every window of workspace `from` onto `to`.
    fn merge_ws(&mut self, from: usize, to: usize) {
        if from == to {
            return;
        }
        let ws = std::mem::take(&mut self.workspaces[from].windows);
        let fs = std::mem::take(&mut self.workspaces[from].float_stack);
        let f = self.workspaces[from].focused.take();
        let t = &mut self.workspaces[to];
        t.windows.extend(ws);
        t.float_stack.extend(fs);
        if t.focused.is_none() {
            t.focused = f;
        }
    }

    pub fn active_ws(&self) -> usize {
        self.outputs.get(self.active_output).map(|(_, w)| *w).unwrap_or(0)
    }

    pub fn ws_of(&self, w: &Window) -> Option<usize> {
        self.workspaces.iter().position(|ws| ws.windows.contains(w))
    }

    pub fn output_of_ws(&self, ws: usize) -> Option<usize> {
        self.outputs.iter().position(|(_, w)| *w == ws)
    }

    pub fn window_for_surface(&self, s: &WlSurface) -> Option<Window> {
        self.workspaces
            .iter()
            .flat_map(|ws| ws.windows.iter())
            .find(|w| smithay::wayland::seat::WaylandFocus::wl_surface(*w).is_some_and(|ws| *ws == *s))
            .cloned()
    }

    pub fn focused_window(&self) -> Option<Window> {
        self.workspaces.get(self.active_ws()).and_then(|ws| ws.focused.clone())
    }

    pub fn is_floating(&self, ws: usize, w: &Window) -> bool {
        self.workspaces[ws].layout == Layout::Float || wd(w).floating
    }

    // ───────────────────────── windows ─────────────────────────

    pub fn add_window(&mut self, w: Window) {
        let ws = self.active_ws();
        {
            let mut d = wd(&w);
            d.floating = self.should_float(&w);
            let g = self.output_geo(self.active_output).unwrap_or_default();
            d.pos = (g.loc + Point::from((g.size.w / 2, g.size.h / 2))).to_f64();
        }
        let wsr = &mut self.workspaces[ws];
        let at = match self.cfg.general.new_window.as_str() {
            "master" | "start" => 0,
            "end" => wsr.windows.len(),
            _ => wsr
                .focused
                .as_ref()
                .and_then(|f| wsr.windows.iter().position(|x| x == f))
                .map(|i| i + 1)
                .unwrap_or(wsr.windows.len()),
        };
        wsr.windows.insert(at, w.clone());
        wsr.float_stack.push(w.clone());
        self.arrange();
        self.focus(Some(w));
    }

    fn should_float(&self, w: &Window) -> bool {
        if w.x11_surface().is_some() {
            return x11_floats(w);
        }
        let Some(t) = w.toplevel() else { return false };
        if is_setup_app(w) || t.parent().is_some() {
            return true;
        }
        smithay::wayland::compositor::with_states(t.wl_surface(), |s| {
            let mut c = s.cached_state.get::<smithay::wayland::shell::xdg::SurfaceCachedState>();
            let c = c.current();
            c.min_size.w > 0 && c.min_size == c.max_size
        })
    }

    pub fn remove_window(&mut self, w: &Window) {
        let Some(ws) = self.ws_of(w) else { return };
        let wsr = &mut self.workspaces[ws];
        let idx = wsr.windows.iter().position(|x| x == w).unwrap_or(0);
        wsr.windows.retain(|x| x != w);
        wsr.float_stack.retain(|x| x != w);
        let was_focused = wsr.focused.as_ref() == Some(w);
        if was_focused {
            wsr.focused = wsr.windows.get(idx.min(wsr.windows.len().saturating_sub(1))).cloned();
        }
        self.space.unmap_elem(w);
        self.arrange();
        if was_focused && Some(ws) == Some(self.active_ws()) {
            let f = self.workspaces[ws].focused.clone();
            self.focus(f);
        }
    }

    /// Move a window to another workspace and keep it focused
    /// (used when a floating window is dragged onto another monitor).
    pub fn move_window_to_ws(&mut self, w: &Window, n: usize) {
        if self.ws_of(w) == Some(n) || n >= self.workspaces.len() {
            return;
        }
        self.remove_window(w);
        let t = &mut self.workspaces[n];
        t.windows.push(w.clone());
        t.float_stack.push(w.clone());
        t.focused = Some(w.clone());
        self.arrange();
        self.focus(Some(w.clone()));
    }

    pub fn focus(&mut self, w: Option<Window>) {
        let serial = SERIAL_COUNTER.next_serial();
        if let Some(w) = &w {
            if let Some(ws) = self.ws_of(w) {
                self.workspaces[ws].focused = Some(w.clone());
                if let Some(o) = self.output_of_ws(ws) {
                    self.active_output = o;
                }
                let st = &mut self.workspaces[ws].float_stack;
                st.retain(|x| x != w);
                st.push(w.clone());
            }
        }
        let visible: Vec<Window> = self.visible_windows();
        for v in &visible {
            v.set_activated(Some(v) == w.as_ref());
            if let Some(t) = v.toplevel() {
                if t.is_initial_configure_sent() {
                    t.send_pending_configure();
                }
            }
        }
        if self.layer_focus.is_none() && self.locked.is_none() {
            let kb = self.seat.get_keyboard().unwrap();
            if let (Some(x), Some(xwm)) = (w.as_ref().and_then(|w| w.x11_surface()), self.xwm.as_mut()) {
                let _ = xwm.raise_window(x);
            }
            let target = w.as_ref().and_then(crate::xwayland::focus_target);
            kb.set_focus(self, target, serial);
        }
        self.sync_space();
    }

    pub fn visible_windows(&self) -> Vec<Window> {
        self.outputs
            .iter()
            .flat_map(|(_, ws)| self.workspaces[*ws].windows.iter().cloned())
            .collect()
    }

    // ───────────────────────── layout ─────────────────────────

    pub fn arrange(&mut self) {
        let gaps = self.cfg.look.gaps.max(0);
        let bw = self.cfg.look.border.max(0);
        for oi in 0..self.outputs.len() {
            let (output, wsi) = self.outputs[oi].clone();
            let Some(og) = self.space.output_geometry(&output) else { continue };
            if og.size.w < 64 || og.size.h < 64 {
                continue; // minimized/hidden nested window: keep the old layout
            }
            let zone = {
                let mut map = layer_map_for_output(&output);
                map.arrange(); // refresh the cached usable area (resizes, bars)
                map.non_exclusive_zone()
            };
            tracing::debug!("arrange {}: output {:?} zone {:?} mode {:?}", output.name(), og, zone, output.current_mode());
            let area = Rectangle::new(og.loc + zone.loc, zone.size);
            let ws = &self.workspaces[wsi];
            let layout = ws.layout;
            let ratio = ws.ratio;
            let wins = ws.windows.clone();

            let tiled: Vec<Window> = wins
                .iter()
                .filter(|w| !self.is_floating(wsi, w) && !wd(w).fullscreen)
                .cloned()
                .collect();
            let bare = self.cfg.look.smart_gaps && tiled.len() == 1 && layout != Layout::Monocle
                || self.cfg.look.smart_gaps && layout == Layout::Monocle;
            let (g, b) = if bare { (0, 0) } else { (gaps, bw) };
            let n = tiled.len();
            let cells = match layout {
                Layout::Tile => tile_cells(area, n, ratio, g),
                Layout::Dwindle => dwindle_cells(area, n, ratio, g),
                Layout::Grid => grid_cells(area, n, g),
                Layout::Center => center_cells(area, n, ratio, g),
                _ => vec![shrink(area, g); n],
            };
            for (w, cell) in tiled.iter().zip(cells) {
                wd(w).bare = bare;
                let content = shrink(cell, b);
                self.set_target(w, content, true, false);
            }
            for w in wins.iter().filter(|w| !tiled.contains(w)) {
                wd(w).bare = false;
                if wd(w).fullscreen {
                    self.set_target(w, og, false, true);
                } else {
                    let geo = wd(w).float_geo;
                    let rect = match geo {
                        Some(mut g) => {
                            // keep floating windows on screen (monitor/nested resize)
                            g.size.w = g.size.w.min(area.size.w).max(1);
                            g.size.h = g.size.h.min(area.size.h).max(1);
                            g.loc.x = g.loc.x.clamp(area.loc.x, area.loc.x + area.size.w - g.size.w);
                            g.loc.y = g.loc.y.clamp(area.loc.y, area.loc.y + area.size.h - g.size.h);
                            if Some(g) != geo {
                                wd(w).float_geo = Some(g);
                            }
                            g
                        }
                        None => {
                            // dialogs keep their own size; normal windows get 60% of the screen
                            let fixed = self.should_float(w);
                            let cur = w.geometry().size;
                            let known = cur.w > 1 && cur.h > 1;
                            let mut size = if fixed && known {
                                cur
                            } else {
                                Size::from((area.size.w * 3 / 5, area.size.h * 3 / 5))
                            };
                            size.w = size.w.min(area.size.w - 2 * gaps).max(1);
                            size.h = size.h.min(area.size.h - 2 * gaps).max(1);
                            let mut loc = area.loc + Point::from(((area.size.w - size.w) / 2, (area.size.h - size.h) / 2));
                            // cascade so new windows don't hide exactly behind each other
                            for _ in 0..12 {
                                let taken = wins.iter().any(|o| o != w && wd(o).float_geo.is_some_and(|g| g.loc == loc));
                                if !taken || loc.x + size.w + 32 > area.loc.x + area.size.w || loc.y + size.h + 32 > area.loc.y + area.size.h {
                                    break;
                                }
                                loc += Point::from((32, 32));
                            }
                            let r = Rectangle::new(loc, size);
                            if !fixed || known {
                                wd(w).float_geo = Some(r);
                            }
                            r
                        }
                    };
                    self.set_target(w, rect, false, false);
                }
            }
        }
        self.sync_space();
        self.request_redraw();
    }

    fn set_target(&mut self, w: &Window, rect: Rectangle<i32, Logical>, tiled: bool, fullscreen: bool) {
        let anim = self.cfg.look.animations;
        {
            let mut d = wd(w);
            if d.target.loc != rect.loc || d.anim_start.is_none() {
                if anim && d.opened.is_some() && d.pos != rect.loc.to_f64() {
                    d.anim_from = d.pos;
                    d.anim_start = Some(Instant::now());
                    self.animating = true;
                } else if d.anim_start.is_none() {
                    d.pos = rect.loc.to_f64();
                }
            }
            d.target = rect;
        }
        if let Some(x) = w.x11_surface() {
            let _ = x.configure(rect);
            if x.is_fullscreen() != fullscreen {
                let _ = x.set_fullscreen(fullscreen);
            }
            return;
        }
        let Some(t) = w.toplevel() else { return };
        let floating = !tiled && !fullscreen;
        let known = wd(w).float_geo.is_some() && !(floating_hint(w));
        t.with_pending_state(|s| {
            if !floating {
                s.size = Some(rect.size);
            } else {
                // floating: let the client pick until we know its size
                s.size = if known { Some(rect.size) } else { None };
            }
            for st in [
                xdg_toplevel::State::TiledLeft,
                xdg_toplevel::State::TiledRight,
                xdg_toplevel::State::TiledTop,
                xdg_toplevel::State::TiledBottom,
            ] {
                if tiled {
                    s.states.set(st);
                } else {
                    s.states.unset(st);
                }
            }
            if fullscreen {
                s.states.set(xdg_toplevel::State::Fullscreen);
            } else {
                s.states.unset(xdg_toplevel::State::Fullscreen);
            }
        });
        if t.is_initial_configure_sent() {
            t.send_pending_configure();
        }
    }

    /// Advance animations; returns true if anything still moves.
    pub fn tick(&mut self) -> bool {
        if !self.animating {
            return false;
        }
        let dur = Duration::from_millis(self.cfg.look.anim_ms.max(1));
        let now = Instant::now();
        let mut any = false;
        for w in self.visible_windows() {
            let mut d = wd(&w);
            if let Some(s) = d.anim_start {
                let t = (now - s).as_secs_f64() / dur.as_secs_f64();
                if t >= 1.0 {
                    d.anim_start = None;
                    d.pos = d.target.loc.to_f64();
                } else {
                    let e = curve(&self.cfg.look.curve, t);
                    let to = d.target.loc.to_f64();
                    d.pos = d.anim_from + (to - d.anim_from).upscale(e);
                    any = true;
                }
            }
            for o in [d.opened, d.ws_fade].into_iter().flatten() {
                if now - o < dur {
                    any = true;
                }
            }
        }
        // a spinning gradient keeps the focused border moving
        if self.cfg.look.gradient_spin != 0.0 && !self.cfg.look.active_gradient.is_empty() && self.focused_window().is_some() {
            any = true;
        }
        self.animating = any;
        self.sync_space();
        any
    }

    /// Push our stacking order + animated positions into the smithay Space.
    pub fn sync_space(&mut self) {
        let mut order: Vec<Window> = vec![];
        for (_, wsi) in &self.outputs {
            let ws = &self.workspaces[*wsi];
            let mut tiled: Vec<Window> =
                ws.windows.iter().filter(|w| !self.is_floating(*wsi, w) && !wd(w).fullscreen).cloned().collect();
            if ws.layout == Layout::Monocle {
                let keep = ws.focused.clone().filter(|f| tiled.contains(f)).or_else(|| tiled.first().cloned());
                tiled.retain(|w| Some(w) == keep.as_ref());
            }
            order.extend(tiled);
            order.extend(
                ws.float_stack
                    .iter()
                    .filter(|w| self.is_floating(*wsi, w) && !wd(w).fullscreen)
                    .cloned(),
            );
            order.extend(ws.windows.iter().filter(|w| wd(w).fullscreen).cloned());
        }
        let stale: Vec<Window> = self.space.elements().filter(|w| !order.contains(w)).cloned().collect();
        for w in stale {
            self.space.unmap_elem(&w);
        }
        for w in order {
            let p = wd(&w).pos.to_i32_round();
            self.space.map_element(w, p, false);
        }
    }

    pub fn request_redraw(&mut self) {
        self.damage_seq += 1;
        match &mut self.backend {
            Backend::Winit(w) => w.backend.window().request_redraw(),
            Backend::Udev(_) => crate::udev::schedule_all(self),
            Backend::Headless(_) | Backend::None => {}
        }
    }

    /// Hit-test: which surface is under `pos`, in global coordinates.
    pub fn surface_under(&self, pos: Point<f64, Logical>) -> Option<(WlSurface, Point<f64, Logical>)> {
        let oi = self.output_at(pos)?;
        if self.locked.is_some() {
            return self.lock_surface_under(oi, pos);
        }
        let (output, wsi) = &self.outputs[oi];
        let og = self.space.output_geometry(output)?;
        let map = layer_map_for_output(output);
        let fullscreen = self.workspaces[*wsi].windows.iter().any(|w| wd(w).fullscreen);

        let layer_hit = |layer: WlrLayer| {
            map.layer_under(layer, pos - og.loc.to_f64()).and_then(|l| {
                let lg = map.layer_geometry(l)?;
                l.surface_under(pos - og.loc.to_f64() - lg.loc.to_f64(), WindowSurfaceType::ALL)
                    .map(|(s, p)| (s, (p + lg.loc + og.loc).to_f64()))
            })
        };
        if let Some(h) = layer_hit(WlrLayer::Overlay) {
            return Some(h);
        }
        if let Some(h) = self.x11_or_under(pos) {
            return Some(h);
        }
        // app menus sit above every window (see render), so they're hit first
        if let Some(h) = self.menu_under(pos) {
            return Some(h);
        }
        if !fullscreen {
            if let Some(h) = layer_hit(WlrLayer::Top) {
                return Some(h);
            }
        }
        if let Some((w, loc)) = self.space.element_under(pos) {
            if let Some((s, p)) = w.surface_under(pos - loc.to_f64(), WindowSurfaceType::ALL) {
                return Some((s, (p + loc).to_f64()));
            }
        }
        layer_hit(WlrLayer::Bottom).or_else(|| layer_hit(WlrLayer::Background))
    }

    /// An open xdg popup (menu, dropdown, tooltip) under the pointer.
    pub fn menu_under(&self, pos: Point<f64, Logical>) -> Option<(WlSurface, Point<f64, Logical>)> {
        for w in self.space.elements() .rev() {
            let Some(surf) = smithay::wayland::seat::WaylandFocus::wl_surface(w) else { continue };
            let Some(loc) = self.space.element_location(w) else { continue };
            for (popup, off) in smithay::desktop::PopupManager::popups_for_surface(&surf) {
                let at = (loc + off - popup.geometry().loc).to_f64();
                if let Some((s, p)) = smithay::desktop::utils::under_from_surface_tree(popup.wl_surface(), pos, at.to_i32_round(), WindowSurfaceType::ALL) {
                    return Some((s, p.to_f64()));
                }
            }
        }
        None
    }

    /// Some app has a menu open (focus-follows-mouse waits until it closes).
    pub fn menu_open(&self) -> bool {
        !self.x11_or.is_empty()
            || self.space.elements().any(|w| {
                smithay::wayland::seat::WaylandFocus::wl_surface(w).is_some_and(|s| smithay::desktop::PopupManager::popups_for_surface(&s).next().is_some())
            })
    }

    pub fn window_under(&self, pos: Point<f64, Logical>) -> Option<Window> {
        if self.locked.is_some() {
            return None;
        }
        self.space.element_under(pos).map(|(w, _)| w.clone())
    }

    /// Give keyboard focus to an exclusive layer surface (launchers etc.).
    pub fn update_layer_focus(&mut self) {
        if self.locked.is_some() {
            return;
        }
        let mut want: Option<WlSurface> = None;
        for (o, _) in &self.outputs {
            let map = layer_map_for_output(o);
            for l in map.layers().rev() {
                let ki = l.cached_state().keyboard_interactivity;
                if ki == KeyboardInteractivity::Exclusive && matches!(l.layer(), WlrLayer::Top | WlrLayer::Overlay) {
                    want = Some(l.wl_surface().clone());
                    break;
                }
            }
        }
        if want != self.layer_focus {
            let kb = self.seat.get_keyboard().unwrap();
            let serial = SERIAL_COUNTER.next_serial();
            self.layer_focus = want.clone();
            match want {
                Some(s) => kb.set_focus(self, Some(s.into()), serial),
                None => {
                    let f = self.focused_window();
                    self.focus(f);
                }
            }
        }
    }

    pub fn reload_config(&mut self) {
        match Config::load() {
            Ok(cfg) => {
                let kb = self.seat.get_keyboard().unwrap();
                let xkb = xkb_from_cfg(&cfg);
                if let Err(e) = kb.set_xkb_config(self, xkb) {
                    tracing::warn!("invalid keyboard layout in config: {e:?}");
                }
                kb.change_repeat_info(cfg.input.repeat_rate, cfg.input.repeat_delay);
                self.cursor = Cursor::load(&cfg.input.cursor_theme, cfg.input.cursor_size);
                self.named_cursors.clear();
                crate::set_cursor_env(&cfg);
                self.binds = crate::input::parse_binds(&cfg);
                let layout = Layout::parse(&cfg.general.layout);
                if layout != Layout::parse(&self.cfg.general.layout) {
                    for ws in &mut self.workspaces {
                        ws.layout = layout;
                    }
                }
                self.cfg = cfg;
                if let Backend::Udev(u) = &mut self.backend {
                    u.configure_devices(&self.cfg);
                }
                for w in self.workspaces.iter().flat_map(|w| w.windows.iter()) {
                    wd(w).border_key = None;
                }
                self.bg_elems.clear();
                self.wall_files = crate::wallpaper::collect(&self.cfg.look.wallpaper);
                self.wall_idx = self.wall_idx.min(self.wall_files.len().saturating_sub(1));
                self.wall_req.clear();
                self.apply_monitors();
                self.update_night();
                tracing::info!("config reloaded");
                self.components.reset();
                let cfg = self.cfg.clone();
                self.components.sync(&cfg);
                self.ipc_broadcast(&cry_common::ipc::Event::Reload);
                self.arrange();
            }
            Err(e) => tracing::error!("config reload failed, keeping old config: {e}"),
        }
    }

    pub fn named_cursor(&mut self, icon: smithay::input::pointer::CursorIcon) -> &crate::render::Cursor {
        use smithay::input::pointer::CursorIcon;
        if icon == CursorIcon::Default {
            return &self.cursor;
        }
        if !self.named_cursors.contains_key(&icon) {
            let mut names = vec![icon.name()];
            names.extend_from_slice(icon.alt_names());
            match crate::render::Cursor::load_named(&self.cfg.input.cursor_theme, self.cfg.input.cursor_size, &names) {
                Some(c) => {
                    self.named_cursors.insert(icon, c);
                }
                None => return &self.cursor,
            }
        }
        &self.named_cursors[&icon]
    }

    /// Start `[general] autostart` once (after XWayland is up, or gave up).
    pub fn run_autostart(&mut self) {
        if self.components.hold {
            self.components.hold = false;
            self.components.display = self.xdisplay;
            let cfg = self.cfg.clone();
            self.components.sync(&cfg);
        }
        let Some(list) = self.pending_autostart.take() else { return };
        for cmd in &list {
            // cry-bar / cry-notify replace these when enabled
            let bin = cmd.split_whitespace().next().unwrap_or("");
            let replaced = match bin {
                "waybar" | "yambar" | "eww" => self.cfg.components.bar.then_some("bar"),
                "mako" | "dunst" | "swaync" | "fnott" => self.cfg.components.notify.then_some("notify"),
                _ => None,
            };
            if let Some(c) = replaced {
                tracing::info!("not autostarting {bin}: cry-{c} is enabled (switch it off in [components] to use {bin})");
                continue;
            }
            self.spawn(cmd);
        }
    }

    pub fn spawn(&self, cmd: &str) {
        let cmd = cmd.trim();
        if cmd.is_empty() {
            return;
        }
        tracing::info!("spawn: {cmd}");
        let mut c = std::process::Command::new("/bin/sh");
        c.arg("-c").arg(format!("{cmd} &"));
        match self.xdisplay {
            Some(n) => {
                c.env("DISPLAY", format!(":{n}"));
            }
            None => {
                c.env_remove("DISPLAY");
            }
        }
        match c.spawn() {
            Ok(mut child) => {
                std::thread::spawn(move || {
                    let _ = child.wait();
                });
            }
            Err(e) => tracing::error!("failed to spawn {cmd}: {e}"),
        }
    }
}

/// dialogs / fixed-size windows pick their own size
fn floating_hint(w: &Window) -> bool {
    if w.x11_surface().is_some() {
        return x11_floats(w);
    }
    let Some(t) = w.toplevel() else { return false };
    is_setup_app(w) || t.parent().is_some()
        || smithay::wayland::compositor::with_states(t.wl_surface(), |s| {
            let mut c = s.cached_state.get::<smithay::wayland::shell::xdg::SurfaceCachedState>();
            let c = c.current();
            c.min_size.w > 0 && c.min_size == c.max_size
        })
}

/// X11 dialogs, transients, splash screens and fixed-size windows float.
pub fn x11_floats(w: &Window) -> bool {
    use smithay::xwayland::xwm::WmWindowType as T;
    let Some(x) = w.x11_surface() else { return false };
    if x.is_transient_for().is_some() || x.is_popup() {
        return true;
    }
    if matches!(x.window_type(), Some(T::Dialog | T::Splash | T::Utility | T::Toolbar | T::Menu | T::DropdownMenu | T::PopupMenu | T::Tooltip | T::Notification)) {
        return true;
    }
    matches!((x.min_size(), x.max_size()), (Some(a), Some(b)) if a.w > 0 && a == b)
}

/// our own setup app floats, centered, at the size it asks for
pub fn is_setup_app(w: &Window) -> bool {
    w.toplevel().is_some_and(|t| {
        smithay::wayland::compositor::with_states(t.wl_surface(), |s| {
            s.data_map
                .get::<smithay::wayland::shell::xdg::XdgToplevelSurfaceData>()
                .and_then(|d| d.lock().unwrap().app_id.clone())
                .is_some_and(|a| a == "crywm-setup")
        })
    })
}

pub fn xkb_from_cfg(cfg: &Config) -> XkbConfig<'_> {
    XkbConfig {
        layout: &cfg.input.kb_layout,
        variant: &cfg.input.kb_variant,
        options: if cfg.input.kb_options.is_empty() { None } else { Some(cfg.input.kb_options.clone()) },
        ..Default::default()
    }
}

pub fn ease_out_cubic(t: f64) -> f64 {
    let t = t.clamp(0.0, 1.0) - 1.0;
    t * t * t + 1.0
}

/// Animation curves: "smooth" (ease-out cubic), "spring" (overshoot) or "linear".
pub fn curve(name: &str, t: f64) -> f64 {
    let t = t.clamp(0.0, 1.0);
    match name {
        "linear" => t,
        "spring" => {
            let c1 = 1.70158;
            let c3 = c1 + 1.0;
            1.0 + c3 * (t - 1.0).powi(3) + c1 * (t - 1.0).powi(2)
        }
        _ => ease_out_cubic(t),
    }
}

/// Dwindle / spiral: each window takes `ratio` of what is left, alternating split direction.
pub fn dwindle_cells(area: Rectangle<i32, Logical>, n: usize, ratio: f32, g: i32) -> Vec<Rectangle<i32, Logical>> {
    let mut rest = shrink(area, g);
    let mut out = vec![];
    for i in 0..n {
        if i == n - 1 {
            out.push(rest);
            break;
        }
        let r = if i == 0 { ratio } else { 0.5 };
        if i % 2 == 0 {
            let w = (((rest.size.w - g) as f32) * r) as i32;
            out.push(Rectangle::new(rest.loc, Size::from((w, rest.size.h))));
            rest = Rectangle::new(rest.loc + Point::from((w + g, 0)), Size::from((rest.size.w - w - g, rest.size.h)));
        } else {
            let h = (((rest.size.h - g) as f32) * r) as i32;
            out.push(Rectangle::new(rest.loc, Size::from((rest.size.w, h))));
            rest = Rectangle::new(rest.loc + Point::from((0, h + g)), Size::from((rest.size.w, rest.size.h - h - g)));
        }
    }
    out
}

/// Even grid.
pub fn grid_cells(area: Rectangle<i32, Logical>, n: usize, g: i32) -> Vec<Rectangle<i32, Logical>> {
    if n == 0 {
        return vec![];
    }
    let a = shrink(area, g);
    let cols = (n as f64).sqrt().ceil() as i32;
    let rows = ((n as i32) + cols - 1) / cols;
    let mut out = vec![];
    for i in 0..n as i32 {
        let r = i / cols;
        let in_row = if r == rows - 1 { n as i32 - r * cols } else { cols };
        let c = i % cols;
        let w = (a.size.w - g * (in_row - 1)) / in_row;
        let h = (a.size.h - g * (rows - 1)) / rows;
        out.push(Rectangle::new(
            a.loc + Point::from((c * (w + g), r * (h + g))),
            Size::from((w, h)),
        ));
    }
    out
}

/// Centered master with stacks on both sides.
pub fn center_cells(area: Rectangle<i32, Logical>, n: usize, ratio: f32, g: i32) -> Vec<Rectangle<i32, Logical>> {
    let a = shrink(area, g);
    match n {
        0 => vec![],
        1 => {
            let w = ((a.size.w as f32) * ratio.max(0.5)) as i32;
            vec![Rectangle::new(a.loc + Point::from(((a.size.w - w) / 2, 0)), Size::from((w, a.size.h)))]
        }
        2 => tile_cells(area, 2, ratio, g),
        _ => {
            let mw = (((a.size.w - 2 * g) as f32) * ratio) as i32;
            let side = (a.size.w - mw - 2 * g) / 2;
            let master = Rectangle::new(a.loc + Point::from((side + g, 0)), Size::from((mw, a.size.h)));
            let rest = n - 1;
            let left_n = rest / 2;
            let right_n = rest - left_n;
            let column = |x: i32, k: usize| -> Vec<Rectangle<i32, Logical>> {
                let k = k as i32;
                let h = (a.size.h - g * (k - 1)) / k;
                (0..k).map(|i| Rectangle::new(Point::from((x, a.loc.y + i * (h + g))), Size::from((side, h)))).collect()
            };
            let mut out = vec![master];
            out.extend(column(a.loc.x + side + g + mw + g, right_n));
            out.extend(column(a.loc.x, left_n));
            out
        }
    }
}

pub fn shrink(r: Rectangle<i32, Logical>, by: i32) -> Rectangle<i32, Logical> {
    Rectangle::new(
        r.loc + Point::from((by, by)),
        Size::from(((r.size.w - 2 * by).max(1), (r.size.h - 2 * by).max(1))),
    )
}

/// Master/stack tiling with gaps.
pub fn tile_cells(area: Rectangle<i32, Logical>, n: usize, ratio: f32, g: i32) -> Vec<Rectangle<i32, Logical>> {
    let a = shrink(area, g);
    match n {
        0 => vec![],
        1 => vec![a],
        _ => {
            let mw = (((a.size.w - g) as f32) * ratio) as i32;
            let mut v = vec![Rectangle::new(a.loc, Size::from((mw, a.size.h)))];
            let sx = a.loc.x + mw + g;
            let sw = a.size.w - mw - g;
            let k = (n - 1) as i32;
            let h = (a.size.h - g * (k - 1)) / k;
            for i in 0..k {
                let y = a.loc.y + i * (h + g);
                let hh = if i == k - 1 { a.loc.y + a.size.h - y } else { h };
                v.push(Rectangle::new(Point::from((sx, y)), Size::from((sw, hh))));
            }
            v
        }
    }
}
