//! cry-shell: run egui on wlr-layer-shell surfaces.
//!
//! One process = one [`App`]. The app describes its surface ([`Spec`]) and
//! draws with egui; cry-shell does the Wayland, EGL, input and redraw plumbing.
//! Rendering only happens when something changed (input, a wake-up from a
//! background thread, or egui asking for an animation frame).

pub mod icons;
pub mod style;
pub mod desktop;
pub mod clip;

use std::{
    ffi::c_void,
    sync::Arc,
    time::{Duration, Instant},
};

pub use egui;
use khronos_egl as egl;
use smithay_client_toolkit::{
    compositor::{CompositorHandler, CompositorState, Region},
    delegate_registry,
    output::{OutputHandler, OutputState},
    reexports::{
        calloop::{self, ping::Ping, EventLoop, LoopHandle},
        calloop_wayland_source::WaylandSource,
    },
    registry::{ProvidesRegistryState, RegistryState},
    registry_handlers,
    seat::{
        keyboard::{KeyEvent, KeyboardHandler, Keysym, Modifiers},
        pointer::{PointerEvent, PointerEventKind, PointerHandler},
        Capability, SeatHandler, SeatState,
    },
    session_lock::{SessionLock, SessionLockHandler, SessionLockState, SessionLockSurface, SessionLockSurfaceConfigure},
    shell::{
        wlr_layer::{LayerShell, LayerShellHandler, LayerSurface, LayerSurfaceConfigure},
        WaylandSurface,
    },
};
pub use smithay_client_toolkit::shell::wlr_layer::{Anchor, KeyboardInteractivity, Layer};
use wayland_client::{
    globals::registry_queue_init,
    protocol::{wl_keyboard, wl_output, wl_pointer, wl_seat, wl_surface},
    Connection, Proxy, QueueHandle,
};

/// How a surface should look on screen.
#[derive(Clone, Debug, PartialEq)]
pub struct Spec {
    pub namespace: String,
    pub layer: Layer,
    pub anchor: Anchor,
    /// logical size; 0 on an axis anchored on both sides = stretch
    pub size: (u32, u32),
    pub exclusive_zone: i32,
    /// top, right, bottom, left
    pub margin: [i32; 4],
    pub keyboard: KeyboardInteractivity,
    /// false = no surface at all (e.g. OSD between pop-ups)
    pub visible: bool,
}

impl Default for Spec {
    fn default() -> Self {
        Spec {
            namespace: "cry".into(),
            layer: Layer::Top,
            anchor: Anchor::TOP,
            size: (100, 100),
            exclusive_zone: 0,
            margin: [0; 4],
            keyboard: KeyboardInteractivity::None,
            visible: true,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outputs {
    /// one surface on every output (bar, dock)
    All,
    /// one surface on the output crywm considers active (launcher, notifications)
    Active,
}

/// Per-frame info and controls handed to [`App::ui`].
pub struct Frame {
    pub output: String,
    /// logical surface size
    pub size: egui::Vec2,
    /// this surface has keyboard focus
    pub focused: bool,
    pub caps_lock: bool,
    pub(crate) exit: bool,
    pub(crate) unlock: bool,
    pub(crate) input: Option<Vec<egui::Rect>>,
}

impl Frame {
    /// Quit the app after this frame.
    pub fn exit(&mut self) {
        self.exit = true;
    }
    /// Session-lock apps: end the lock (after a successful password check), then quit.
    pub fn unlock(&mut self) {
        self.unlock = true;
    }
    /// Only these rects take mouse input; clicks elsewhere go to windows below.
    pub fn input_rects(&mut self, rects: Vec<egui::Rect>) {
        self.input = Some(rects);
    }
}

pub trait App: 'static {
    fn outputs(&self) -> Outputs {
        Outputs::Active
    }
    /// Read after every frame; changes are applied to the surface.
    fn spec(&self, output: &str) -> Spec;
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut Frame);
    /// Called when woken (see [`Waker`]) and every loop turn: drain channels here.
    /// Return true to redraw.
    fn poll(&mut self) -> bool {
        false
    }
    /// Return true to quit (e.g. Escape in a launcher).
    fn should_exit(&self) -> bool {
        false
    }
    /// true = this is a lock screen: take an ext-session-lock and draw one
    /// lock surface per output instead of layer surfaces.
    fn session_lock(&self) -> bool {
        false
    }
}

/// Mouse-wheel movement this frame (positive = up), in "notches"-ish points.
pub fn wheel(ui: &egui::Ui) -> f32 {
    ui.input(|i| {
        i.raw
            .events
            .iter()
            .map(|e| match e {
                egui::Event::MouseWheel { delta, .. } => delta.y,
                _ => 0.0,
            })
            .sum()
    })
}

/// Wake the event loop from another thread (then [`App::poll`] runs).
#[derive(Clone)]
pub struct Waker(Ping);

impl Waker {
    pub fn wake(&self) {
        self.0.ping();
    }
}

// ───────────────────────────── EGL ─────────────────────────────

type Egl = egl::DynamicInstance<egl::EGL1_4>;

struct Gl {
    egl: Egl,
    display: egl::Display,
    config: egl::Config,
    context: egl::Context,
    glow: Arc<glow::Context>,
}

impl Gl {
    fn new(conn: &Connection) -> Result<Gl, String> {
        let egl = unsafe { Egl::load_required() }.map_err(|e| format!("libEGL: {e}"))?;
        let display_ptr = conn.backend().display_ptr() as *mut c_void;
        let display = unsafe { egl.get_display(display_ptr) }.ok_or("no EGL display")?;
        egl.initialize(display).map_err(|e| format!("eglInitialize: {e}"))?;
        egl.bind_api(egl::OPENGL_ES_API).map_err(|e| e.to_string())?;
        let attrs = [
            egl::RED_SIZE, 8, egl::GREEN_SIZE, 8, egl::BLUE_SIZE, 8, egl::ALPHA_SIZE, 8,
            egl::SURFACE_TYPE, egl::WINDOW_BIT,
            egl::RENDERABLE_TYPE, egl::OPENGL_ES2_BIT,
            egl::NONE,
        ];
        let config = egl.choose_first_config(display, &attrs).map_err(|e| e.to_string())?.ok_or("no EGL config")?;
        let context = [3, 2]
            .iter()
            .find_map(|v| egl.create_context(display, config, None, &[egl::CONTEXT_CLIENT_VERSION, *v, egl::NONE]).ok())
            .ok_or("could not create a GLES context")?;
        egl.make_current(display, None, None, Some(context)).map_err(|e| e.to_string())?;
        let glow = unsafe {
            glow::Context::from_loader_function(|s| {
                egl.get_proc_address(s).map_or(std::ptr::null(), |p| p as *const c_void)
            })
        };
        Ok(Gl { egl, display, config, context, glow: Arc::new(glow) })
    }
}

// ───────────────────────────── surfaces ─────────────────────────────

enum Role {
    Layer(LayerSurface),
    Lock(SessionLockSurface),
}

impl Role {
    fn wl_surface(&self) -> &wl_surface::WlSurface {
        match self {
            Role::Layer(l) => l.wl_surface(),
            Role::Lock(l) => l.wl_surface(),
        }
    }
}

struct Surf {
    output: Option<wl_output::WlOutput>,
    output_name: String,
    layer: Role,
    spec: Spec,
    configured: bool,
    /// logical size from the compositor
    size: (u32, u32),
    scale: i32,
    wl_egl: Option<wayland_egl::WlEglSurface>,
    egl_surface: Option<egl::Surface>,
    ctx: egui::Context,
    painter: Option<egui_glow::Painter>,
    events: Vec<egui::Event>,
    pointer: Option<egui::Pos2>,
    dirty: bool,
    frame_pending: bool,
    repaint_at: Option<Instant>,
    input_rects: Option<Vec<egui::Rect>>,
}

struct Shell<A: App> {
    app: A,
    registry: RegistryState,
    outputs: OutputState,
    seats: SeatState,
    compositor: CompositorState,
    layer_shell: Option<LayerShell>,
    lock_state: Option<SessionLockState>,
    lock: Option<SessionLock>,
    lock_failed: bool,
    caps_lock: bool,
    gl: Gl,
    surfaces: Vec<Surf>,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    pointer: Option<wl_pointer::WlPointer>,
    kb_focus: Option<wl_surface::WlSurface>,
    mods: egui::Modifiers,
    exit: bool,
    start: Instant,
    visuals: style::Theme,
}

/// Run an app until it exits.
pub fn run<A: App>(make: impl FnOnce(Waker) -> A) -> Result<(), String> {
    let conn = Connection::connect_to_env().map_err(|e| format!("no Wayland compositor: {e}"))?;
    let (globals, queue) = registry_queue_init(&conn).map_err(|e| e.to_string())?;
    let qh: QueueHandle<Shell<A>> = queue.handle();
    let mut event_loop: EventLoop<Shell<A>> = EventLoop::try_new().map_err(|e| e.to_string())?;
    let handle = event_loop.handle();
    WaylandSource::new(conn.clone(), queue).insert(handle.clone()).map_err(|e| e.to_string())?;

    let (ping, ping_source) = calloop::ping::make_ping().map_err(|e| e.to_string())?;
    handle
        .insert_source(ping_source, |_, _, shell: &mut Shell<A>| {
            if shell.app.poll() {
                shell.dirty_all();
            }
        })
        .map_err(|e| e.to_string())?;
    let app = make(Waker(ping));

    let compositor = CompositorState::bind(&globals, &qh).map_err(|_| "wl_compositor missing")?;
    let locking = app.session_lock();
    let layer_shell = if locking { LayerShell::bind(&globals, &qh).ok() } else { Some(LayerShell::bind(&globals, &qh).map_err(|_| "this compositor has no layer-shell (run inside crywm)")?) };
    let (lock_state, lock) = if locking {
        let st = SessionLockState::new(&globals, &qh);
        let lock = st.lock(&qh).map_err(|_| "this compositor can't lock the session (no ext-session-lock)")?;
        (Some(st), Some(lock))
    } else {
        (None, None)
    };
    let gl = Gl::new(&conn)?;

    let mut shell = Shell {
        app,
        registry: RegistryState::new(&globals),
        outputs: OutputState::new(&globals, &qh),
        seats: SeatState::new(&globals, &qh),
        compositor,
        layer_shell,
        lock_state,
        lock,
        lock_failed: false,
        caps_lock: false,
        gl,
        surfaces: vec![],
        keyboard: None,
        pointer: None,
        kb_focus: None,
        mods: egui::Modifiers::default(),
        exit: false,
        start: Instant::now(),
        visuals: style::Theme::load(),
    };
    // learn outputs first
    event_loop.dispatch(Duration::from_millis(50), &mut shell).map_err(|e| e.to_string())?;
    event_loop.dispatch(Duration::from_millis(20), &mut shell).map_err(|e| e.to_string())?;

    let mut theme_check = Instant::now();
    loop {
        if shell.app.poll() {
            shell.dirty_all();
        }
        if theme_check.elapsed() > Duration::from_secs(1) {
            theme_check = Instant::now();
            if shell.visuals.reload_if_changed() {
                shell.dirty_all();
            }
        }
        shell.sync_surfaces(&qh);
        shell.draw_all(&qh, &conn);
        if shell.lock_failed {
            return Err("the compositor refused the lock (is the session already locked?)".into());
        }
        if shell.exit || shell.app.should_exit() {
            // a lock is only ever released through Frame::unlock (after the password
            // check); quitting any other way leaves the session locked
            let _ = conn.roundtrip();
            break;
        }
        // sleep until the next wanted repaint (or an event)
        let now = Instant::now();
        let next = shell
            .surfaces
            .iter()
            .filter_map(|s| s.repaint_at)
            .min()
            .map(|t| t.saturating_duration_since(now))
            .unwrap_or(Duration::from_millis(1000))
            .min(Duration::from_millis(1000));
        event_loop.dispatch(Some(next), &mut shell).map_err(|e| e.to_string())?;
        let _ = conn.flush();
    }
    // release GL objects before the context goes away
    for s in &mut shell.surfaces {
        if let Some(mut p) = s.painter.take() {
            p.destroy();
        }
    }
    let _ = handle;
    Ok(())
}

impl<A: App> Shell<A> {
    fn dirty_all(&mut self) {
        for s in &mut self.surfaces {
            s.dirty = true;
        }
    }

    /// Create / destroy / update layer surfaces to match the app's specs.
    fn sync_surfaces(&mut self, qh: &QueueHandle<Self>) {
        if self.lock_state.is_some() {
            return self.sync_lock_surfaces(qh);
        }
        let want_outputs: Vec<(Option<wl_output::WlOutput>, String)> = match self.app.outputs() {
            Outputs::All => self
                .outputs
                .outputs()
                .map(|o| {
                    let name = self.outputs.info(&o).and_then(|i| i.name).unwrap_or_default();
                    (Some(o), name)
                })
                .collect(),
            Outputs::Active => vec![(None, String::new())],
        };
        // drop surfaces for outputs that are gone or hidden
        let app = &self.app;
        self.surfaces.retain_mut(|s| {
            let keep = want_outputs.iter().any(|(o, _)| *o == s.output) && app.spec(&s.output_name).visible;
            if !keep {
                if let Some(mut p) = s.painter.take() {
                    p.destroy();
                }
            }
            keep
        });
        for (o, name) in want_outputs {
            let spec = self.app.spec(&name);
            if !spec.visible {
                continue;
            }
            if let Some(s) = self.surfaces.iter_mut().find(|s| s.output == o) {
                if s.spec != spec {
                    let Role::Layer(l) = &s.layer else { continue };
                    apply_spec(l, &spec, Some(&s.spec));
                    l.commit();
                    s.spec = spec;
                    s.dirty = true;
                }
                continue;
            }
            let Some(ls) = &self.layer_shell else { continue };
            let surface = self.compositor.create_surface(qh);
            let layer = ls.create_layer_surface(qh, surface, spec.layer, Some(spec.namespace.clone()), o.as_ref());
            apply_spec(&layer, &spec, None);
            layer.commit();
            self.push_surf(o, name, Role::Layer(layer), spec);
        }
    }

    /// Lock mode: one lock surface per output, once the compositor says we're locked.
    fn sync_lock_surfaces(&mut self, qh: &QueueHandle<Self>) {
        let Some(lock) = self.lock.clone() else { return };
        if !lock.is_locked() {
            return;
        }
        let outs: Vec<(wl_output::WlOutput, String)> =
            self.outputs.outputs().map(|o| (o.clone(), self.outputs.info(&o).and_then(|i| i.name).unwrap_or_default())).collect();
        self.surfaces.retain_mut(|s| {
            let keep = outs.iter().any(|(o, _)| Some(o) == s.output.as_ref());
            if !keep {
                if let Some(mut p) = s.painter.take() {
                    p.destroy();
                }
            }
            keep
        });
        for (o, name) in outs {
            if self.surfaces.iter().any(|s| s.output.as_ref() == Some(&o)) {
                continue;
            }
            let surface = self.compositor.create_surface(qh);
            let ls = lock.create_lock_surface(surface, &o, qh);
            let spec = self.app.spec(&name);
            self.push_surf(Some(o), name, Role::Lock(ls), spec);
        }
    }

    fn push_surf(&mut self, output: Option<wl_output::WlOutput>, name: String, layer: Role, spec: Spec) {
        {
            let ctx = egui::Context::default();
            ctx.set_fonts(style::fonts());
            self.visuals.apply(&ctx);
            self.surfaces.push(Surf {
                output,
                output_name: name,
                layer,
                spec,
                configured: false,
                size: (0, 0),
                scale: 1,
                wl_egl: None,
                egl_surface: None,
                ctx,
                painter: None,
                events: vec![],
                pointer: None,
                dirty: true,
                frame_pending: false,
                repaint_at: None,
                input_rects: None,
            });
        }
    }

    fn draw_all(&mut self, qh: &QueueHandle<Self>, _conn: &Connection) {
        let now = Instant::now();
        for i in 0..self.surfaces.len() {
            let s = &mut self.surfaces[i];
            if s.repaint_at.is_some_and(|t| t <= now) {
                s.repaint_at = None;
                s.dirty = true;
            }
            if !s.configured || !s.dirty || s.frame_pending || s.size.0 == 0 || s.size.1 == 0 {
                continue;
            }
            self.draw(i, qh);
        }
    }

    fn draw(&mut self, i: usize, qh: &QueueHandle<Self>) {
        let gl = &self.gl;
        let s = &mut self.surfaces[i];
        let (w, h) = (s.size.0 as i32 * s.scale, s.size.1 as i32 * s.scale);
        // (re)create the EGL surface at the right pixel size
        if s.wl_egl.is_none() {
            let Ok(we) = wayland_egl::WlEglSurface::new(s.layer.wl_surface().id(), w, h) else { return };
            let es = unsafe { gl.egl.create_window_surface(gl.display, gl.config, we.ptr() as egl::NativeWindowType, None) };
            let Ok(es) = es else { return };
            s.wl_egl = Some(we);
            s.egl_surface = Some(es);
        } else if let Some(we) = &s.wl_egl {
            let (cw, ch) = we.get_size();
            if (cw, ch) != (w, h) {
                we.resize(w, h, 0, 0);
            }
        }
        let es = s.egl_surface.unwrap();
        if gl.egl.make_current(gl.display, Some(es), Some(es), Some(gl.context)).is_err() {
            return;
        }
        let _ = gl.egl.swap_interval(gl.display, 0);
        if s.painter.is_none() {
            match egui_glow::Painter::new(gl.glow.clone(), "", None, false) {
                Ok(p) => s.painter = Some(p),
                Err(e) => {
                    eprintln!("egui painter: {e}");
                    self.exit = true;
                    return;
                }
            }
        }

        let ppp = s.scale as f32;
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(s.size.0 as f32, s.size.1 as f32))),
            time: Some(self.start.elapsed().as_secs_f64()),
            events: std::mem::take(&mut s.events),
            focused: true,
            ..Default::default()
        };
        s.ctx.set_pixels_per_point(ppp);
        let mut frame = Frame {
            output: s.output_name.clone(),
            size: egui::vec2(s.size.0 as f32, s.size.1 as f32),
            focused: self.kb_focus.as_ref() == Some(s.layer.wl_surface()),
            caps_lock: self.caps_lock,
            exit: false,
            unlock: false,
            input: None,
        };
        let app = &mut self.app;
        let out = s.ctx.run_ui(raw, |ui| app.ui(ui, &mut frame));
        if frame.exit {
            self.exit = true;
        }
        if frame.unlock {
            if let Some(l) = self.lock.take() {
                l.unlock();
            }
            self.exit = true;
        }

        let mut out = out;
        let prims = s.ctx.tessellate(std::mem::take(&mut out.shapes), out.pixels_per_point);
        unsafe {
            use glow::HasContext;
            gl.glow.viewport(0, 0, w, h);
            gl.glow.clear_color(0.0, 0.0, 0.0, 0.0);
            gl.glow.clear(glow::COLOR_BUFFER_BIT);
        }
        if let Some(p) = &mut s.painter {
            p.paint_and_update_textures([w as u32, h as u32], out.pixels_per_point, &prims, &mut out.textures_delta);
        }
        // input region
        if frame.input != s.input_rects {
            s.input_rects = frame.input.clone();
            match &frame.input {
                Some(rects) => {
                    if let Ok(r) = Region::new(&self.compositor) {
                        for rc in rects {
                            r.add(rc.min.x as i32, rc.min.y as i32, rc.width().ceil() as i32, rc.height().ceil() as i32);
                        }
                        s.layer.wl_surface().set_input_region(Some(r.wl_region()));
                    }
                }
                None => s.layer.wl_surface().set_input_region(None),
            }
        }
        s.layer.wl_surface().set_buffer_scale(s.scale);
        s.layer.wl_surface().frame(qh, smithay_client_toolkit::compositor::FrameCallbackData(s.layer.wl_surface().clone()));
        s.frame_pending = true;
        s.dirty = false;
        let _ = gl.egl.swap_buffers(gl.display, es);

        let delay = out.viewport_output.get(&egui::ViewportId::ROOT).map(|v| v.repaint_delay).unwrap_or(Duration::MAX);
        if delay < Duration::from_secs(3600) {
            let at = Instant::now() + delay;
            s.repaint_at = Some(s.repaint_at.map_or(at, |t| t.min(at)));
        }
    }

    fn surf_mut(&mut self, surface: &wl_surface::WlSurface) -> Option<&mut Surf> {
        self.surfaces.iter_mut().find(|s| s.layer.wl_surface() == surface)
    }
}

fn apply_spec(layer: &LayerSurface, spec: &Spec, old: Option<&Spec>) {
    if old.map(|o| o.anchor) != Some(spec.anchor) {
        layer.set_anchor(spec.anchor);
    }
    layer.set_size(spec.size.0, spec.size.1);
    layer.set_exclusive_zone(spec.exclusive_zone);
    let [t, r, b, l] = spec.margin;
    layer.set_margin(t, r, b, l);
    layer.set_keyboard_interactivity(spec.keyboard);
    if let Some(o) = old {
        if o.layer != spec.layer {
            layer.set_layer(spec.layer);
        }
    }
}

// ───────────────────────────── handlers ─────────────────────────────

impl<A: App> CompositorHandler for Shell<A> {
    fn scale_factor_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, surface: &wl_surface::WlSurface, new_factor: i32) {
        if let Some(s) = self.surf_mut(surface) {
            s.scale = new_factor.max(1);
            s.dirty = true;
        }
    }
    fn transform_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: wl_output::Transform) {}
    fn frame(&mut self, _: &Connection, _: &QueueHandle<Self>, surface: &wl_surface::WlSurface, _: u32) {
        if let Some(s) = self.surf_mut(surface) {
            s.frame_pending = false;
        }
    }
    fn surface_enter(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: &wl_output::WlOutput) {}
    fn surface_leave(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: &wl_output::WlOutput) {}
}

impl<A: App> OutputHandler for Shell<A> {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.outputs
    }
    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
}

impl<A: App> LayerShellHandler for Shell<A> {
    fn closed(&mut self, _: &Connection, _: &QueueHandle<Self>, layer: &LayerSurface) {
        // the compositor took it away (output gone); it'll be recreated if still wanted
        self.surfaces.retain_mut(|s| {
            let gone = matches!(&s.layer, Role::Layer(l) if l == layer);
            if gone {
                if let Some(mut p) = s.painter.take() {
                    p.destroy();
                }
            }
            !gone
        });
        if self.app.outputs() == Outputs::Active {
            self.exit = true;
        }
    }
    fn configure(&mut self, _: &Connection, _: &QueueHandle<Self>, layer: &LayerSurface, cfg: LayerSurfaceConfigure, _: u32) {
        if let Some(s) = self.surfaces.iter_mut().find(|s| matches!(&s.layer, Role::Layer(l) if l == layer)) {
            let (mut w, mut h) = cfg.new_size;
            if w == 0 {
                w = s.spec.size.0.max(1);
            }
            if h == 0 {
                h = s.spec.size.1.max(1);
            }
            s.size = (w, h);
            s.configured = true;
            s.dirty = true;
            s.frame_pending = false;
        }
    }
}

impl<A: App> SessionLockHandler for Shell<A> {
    fn locked(&mut self, _: &Connection, _: &QueueHandle<Self>, _: SessionLock) {
        self.dirty_all();
    }
    fn finished(&mut self, _: &Connection, _: &QueueHandle<Self>, lock: SessionLock) {
        // denied (or taken away): there is nothing for us to do
        if !lock.is_locked() {
            self.lock_failed = true;
        }
        self.lock = None;
        self.exit = true;
    }
    fn configure(&mut self, _: &Connection, _: &QueueHandle<Self>, surface: SessionLockSurface, cfg: SessionLockSurfaceConfigure, _: u32) {
        if let Some(s) = self.surf_mut(surface.wl_surface()) {
            s.size = (cfg.new_size.0.max(1), cfg.new_size.1.max(1));
            s.configured = true;
            s.dirty = true;
            s.frame_pending = false;
        }
    }
}

impl<A: App> SeatHandler for Shell<A> {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seats
    }
    fn new_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}
    fn new_capability(&mut self, _: &Connection, qh: &QueueHandle<Self>, seat: wl_seat::WlSeat, cap: Capability) {
        if cap == Capability::Keyboard && self.keyboard.is_none() {
            self.keyboard = self.seats.get_keyboard(qh, &seat, None).ok();
        }
        if cap == Capability::Pointer && self.pointer.is_none() {
            self.pointer = self.seats.get_pointer(qh, &seat).ok();
        }
    }
    fn remove_capability(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat, cap: Capability) {
        if cap == Capability::Keyboard {
            if let Some(k) = self.keyboard.take() {
                k.release();
            }
        }
        if cap == Capability::Pointer {
            if let Some(p) = self.pointer.take() {
                p.release();
            }
        }
    }
    fn remove_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}
}

impl<A: App> PointerHandler for Shell<A> {
    fn pointer_frame(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_pointer::WlPointer, events: &[PointerEvent]) {
        let mods = self.mods;
        for ev in events {
            let Some(s) = self.surf_mut(&ev.surface) else { continue };
            let pos = egui::pos2(ev.position.0 as f32, ev.position.1 as f32);
            match ev.kind {
                PointerEventKind::Enter { .. } | PointerEventKind::Motion { .. } => {
                    s.pointer = Some(pos);
                    s.events.push(egui::Event::PointerMoved(pos));
                }
                PointerEventKind::Leave { .. } => {
                    s.pointer = None;
                    s.events.push(egui::Event::PointerGone);
                }
                PointerEventKind::Press { button, .. } | PointerEventKind::Release { button, .. } => {
                    let pressed = matches!(ev.kind, PointerEventKind::Press { .. });
                    let b = match button {
                        0x110 => egui::PointerButton::Primary,
                        0x111 => egui::PointerButton::Secondary,
                        0x112 => egui::PointerButton::Middle,
                        _ => continue,
                    };
                    s.events.push(egui::Event::PointerButton { pos, button: b, pressed, modifiers: mods });
                }
                PointerEventKind::Axis { horizontal, vertical, .. } => {
                    let dy = if vertical.discrete != 0 { -vertical.discrete as f32 * 40.0 } else { -vertical.absolute as f32 };
                    let dx = if horizontal.discrete != 0 { -horizontal.discrete as f32 * 40.0 } else { -horizontal.absolute as f32 };
                    s.events.push(egui::Event::MouseWheel {
                        unit: egui::MouseWheelUnit::Point,
                        delta: egui::vec2(dx, dy),
                        phase: egui::TouchPhase::Move,
                        modifiers: mods,
                        source: if vertical.discrete != 0 || horizontal.discrete != 0 { egui::MouseWheelSource::Wheel } else { egui::MouseWheelSource::Unknown },
                    });
                }
            }
            s.dirty = true;
        }
    }
}

fn key_of(sym: Keysym) -> Option<egui::Key> {
    use egui::Key as K;
    Some(match sym {
        Keysym::Return | Keysym::KP_Enter => K::Enter,
        Keysym::Escape => K::Escape,
        Keysym::BackSpace => K::Backspace,
        Keysym::Tab | Keysym::ISO_Left_Tab => K::Tab,
        Keysym::Delete => K::Delete,
        Keysym::Home => K::Home,
        Keysym::End => K::End,
        Keysym::Page_Up => K::PageUp,
        Keysym::Page_Down => K::PageDown,
        Keysym::Up => K::ArrowUp,
        Keysym::Down => K::ArrowDown,
        Keysym::Left => K::ArrowLeft,
        Keysym::Right => K::ArrowRight,
        Keysym::space => K::Space,
        s => {
            let c = s.key_char()?.to_ascii_lowercase();
            return K::from_name(&c.to_string());
        }
    })
}

impl<A: App> Shell<A> {
    fn key(&mut self, ev: &KeyEvent, pressed: bool) {
        let mods = self.mods;
        let Some(focus) = self.kb_focus.clone() else { return };
        let Some(s) = self.surf_mut(&focus) else { return };
        if let Some(k) = key_of(ev.keysym) {
            s.events.push(egui::Event::Key { key: k, physical_key: None, pressed, repeat: false, modifiers: mods });
        }
        if pressed && !mods.ctrl && !mods.alt {
            if let Some(t) = &ev.utf8 {
                if !t.chars().any(|c| c.is_control()) && !t.is_empty() {
                    s.events.push(egui::Event::Text(t.clone()));
                }
            }
        }
        s.dirty = true;
    }
}

impl<A: App> KeyboardHandler for Shell<A> {
    fn enter(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, surface: &wl_surface::WlSurface, _: u32, _: &[u32], _: &[Keysym]) {
        self.kb_focus = Some(surface.clone());
        self.dirty_all();
    }
    fn leave(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: &wl_surface::WlSurface, _: u32) {
        self.kb_focus = None;
        self.dirty_all();
    }
    fn press_key(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: u32, ev: KeyEvent) {
        self.key(&ev, true);
    }
    fn repeat_key(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: u32, ev: KeyEvent) {
        self.key(&ev, true);
    }
    fn release_key(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: u32, ev: KeyEvent) {
        self.key(&ev, false);
    }
    fn update_modifiers(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: u32, m: Modifiers, _: smithay_client_toolkit::seat::keyboard::RawModifiers, _: u32) {
        self.caps_lock = m.caps_lock;
        self.mods = egui::Modifiers { alt: m.alt, ctrl: m.ctrl, shift: m.shift, mac_cmd: false, command: m.ctrl };
        let mods = self.mods;
        if let Some(f) = self.kb_focus.clone() {
            if let Some(s) = self.surf_mut(&f) {
                s.events.push(egui::Event::ModifiersChanged(mods));
            }
        }
    }
}

impl<A: App> ProvidesRegistryState for Shell<A> {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry
    }
    registry_handlers![OutputState, SeatState];
}

delegate_registry!(@<A: App> Shell<A>);
smithay_client_toolkit::delegate_dispatch2!(@<A: App> Shell<A>);

#[allow(unused)]
fn _assert(_: LoopHandle<'static, ()>) {}
