//! TTY backend: DRM/KMS + GBM + libinput through libseat. Single GPU.

use std::collections::HashMap;

use smithay::{
    backend::{
        allocator::{
            gbm::{GbmAllocator, GbmBufferFlags, GbmDevice},
            Fourcc,
        },
        drm::{
            compositor::FrameFlags,
            exporter::gbm::GbmFramebufferExporter,
            output::{DrmOutput, DrmOutputManager, DrmOutputRenderElements},
            DrmDevice, DrmDeviceFd, DrmEvent, DrmNode, NodeType,
        },
        egl::{EGLContext, EGLDisplay},
        input::InputEvent,
        libinput::{LibinputInputBackend, LibinputSessionInterface},
        renderer::{gles::GlesRenderer, ImportDma, ImportEgl, ImportMemWl},
        session::{libseat::LibSeatSession, Event as SessionEvent, Session},
        udev::{all_gpus, primary_gpu, UdevBackend, UdevEvent},
    },
    output::{Mode as WlMode, Output, PhysicalProperties, Subpixel},
    reexports::{
        calloop::{EventLoop, RegistrationToken},
        drm::control::{self, connector, crtc, Device as ControlDevice, ModeTypeFlags},
        input::Libinput,
        rustix::fs::OFlags,
        wayland_server::backend::GlobalId,
    },
    utils::DeviceFd,
    wayland::dmabuf::{DmabufFeedbackBuilder, DmabufState},
};

use crate::{
    render::{self, CryElement, Shaders},
    state::{Backend, CryState},
};

const FORMATS: &[Fourcc] = &[Fourcc::Abgr8888, Fourcc::Argb8888];

type Manager = DrmOutputManager<GbmAllocator<DrmDeviceFd>, GbmFramebufferExporter<DrmDeviceFd>, (), DrmDeviceFd>;
type Out = DrmOutput<GbmAllocator<DrmDeviceFd>, GbmFramebufferExporter<DrmDeviceFd>, (), DrmDeviceFd>;

pub struct Surf {
    output: Output,
    drm: Out,
    global: GlobalId,
    queued: bool,
    scheduled: bool,
    redraw: bool,
    connector: connector::Handle,
    mode: control::Mode,
}

pub struct UdevData {
    pub session: LibSeatSession,
    pub renderer: GlesRenderer,
    manager: Manager,
    devices: Vec<smithay::reexports::input::Device>,
    surfaces: HashMap<crtc::Handle, Surf>,
    _token: RegistrationToken,
    /// for the night light (gamma ramps)
    gamma_fd: DrmDeviceFd,
    /// gains last written per CRTC
    gamma: HashMap<crtc::Handle, [f64; 3]>,
}

impl UdevData {
    pub fn configure_devices(&mut self, cfg: &crate::config::Config) {
        for d in &mut self.devices {
            apply_device_cfg(d, cfg);
        }
    }

    pub fn change_vt(&mut self, vt: i32) -> Result<(), String> {
        self.session.change_vt(vt).map_err(|e| e.to_string())
    }
}

pub fn init(event_loop: &mut EventLoop<'static, CryState>, state: &mut CryState) -> Result<(), Box<dyn std::error::Error>> {
    let (mut session, notifier) = LibSeatSession::new().map_err(|e| format!("could not start a seat session (is seatd/logind running?): {e}"))?;
    let seat = session.seat();

    let gpu_path = primary_gpu(&seat)?
        .or_else(|| all_gpus(&seat).ok()?.into_iter().next())
        .ok_or("no GPU found")?;
    tracing::info!("using GPU {}", gpu_path.display());

    let fd = session.open(&gpu_path, OFlags::RDWR | OFlags::CLOEXEC | OFlags::NOCTTY | OFlags::NONBLOCK)?;
    let fd = DrmDeviceFd::new(DeviceFd::from(fd));
    let gamma_fd = fd.clone();
    let (drm, drm_notifier) = DrmDevice::new(fd.clone(), true)?;
    let gbm = GbmDevice::new(fd)?;
    let node = DrmNode::from_file(drm.device_fd())?;

    let display = unsafe { EGLDisplay::new(gbm.clone())? };
    let ctx = EGLContext::new(&display)?;
    let mut renderer = unsafe { GlesRenderer::new(ctx)? };
    let render_node = node.node_with_type(NodeType::Render).and_then(|n| n.ok()).unwrap_or(node);

    state.shaders = Some(Shaders::compile(&mut renderer).map_err(|e| format!("shaders: {e:?}"))?);
    if renderer.bind_wl_display(&state.dh).is_ok() {
        tracing::info!("EGL hardware acceleration enabled");
    }
    state.shm_state.update_formats(renderer.shm_formats());
    let dma_formats = renderer.dmabuf_formats();
    let fb = DmabufFeedbackBuilder::new(render_node.dev_id(), dma_formats.clone()).build()?;
    let mut ds = DmabufState::new();
    let g = ds.create_global_with_default_feedback::<CryState>(&state.dh, &fb);
    state.dmabuf = Some((ds, g));

    let allocator = GbmAllocator::new(gbm.clone(), GbmBufferFlags::RENDERING | GbmBufferFlags::SCANOUT);
    let exporter = GbmFramebufferExporter::new(gbm.clone(), Some(render_node));
    let render_formats = renderer.egl_context().dmabuf_render_formats().clone();
    let manager = Manager::new(drm, allocator, exporter, Some(gbm), FORMATS.iter().copied(), render_formats);

    let token = event_loop.handle().insert_source(drm_notifier, move |event, _meta, state| match event {
        DrmEvent::VBlank(crtc) => vblank(state, crtc),
        DrmEvent::Error(e) => tracing::error!("drm error: {e:?}"),
    })?;

    // input
    let mut libinput = Libinput::new_with_udev::<LibinputSessionInterface<LibSeatSession>>(session.clone().into());
    libinput.udev_assign_seat(&seat).map_err(|_| "libinput: failed to assign seat")?;
    let li_backend = LibinputInputBackend::new(libinput.clone());
    event_loop.handle().insert_source(li_backend, |mut event, _, state| {
        if let InputEvent::DeviceAdded { device } = &mut event {
            apply_device_cfg(device, &state.cfg);
            if let Backend::Udev(u) = &mut state.backend {
                u.devices.push(device.clone());
            }
        }
        if let InputEvent::DeviceRemoved { device } = &event {
            if let Backend::Udev(u) = &mut state.backend {
                u.devices.retain(|d| d != device);
            }
        }
        state.process_input_event(event);
    })?;

    // VT switching
    let mut li = libinput.clone();
    event_loop.handle().insert_source(notifier, move |event, _, state| match event {
        SessionEvent::PauseSession => {
            tracing::info!("session paused");
            li.suspend();
            if let Backend::Udev(u) = &mut state.backend {
                u.manager.pause();
            }
        }
        SessionEvent::ActivateSession => {
            tracing::info!("session resumed");
            let _ = li.resume();
            if let Backend::Udev(u) = &mut state.backend {
                if let Err(e) = u.manager.activate(false) {
                    tracing::error!("failed to re-activate drm: {e}");
                }
                for s in u.surfaces.values_mut() {
                    s.queued = false;
                    s.scheduled = false;
                }
                // whoever had the screen meanwhile may have reset the gamma
                u.gamma.clear();
            }
            state.blanked = false;
            state.last_input = std::time::Instant::now();
            schedule_all(state);
            state.update_night();
        }
    })?;

    // monitor hotplug
    let udev = UdevBackend::new(&seat)?;
    let our_dev = node.dev_id();
    event_loop.handle().insert_source(udev, move |event, _, state| {
        if let UdevEvent::Changed { device_id } = event {
            if device_id == our_dev {
                scan_connectors(state, true);
            }
        }
    })?;

    state.backend = Backend::Udev(UdevData { session, renderer, manager, devices: vec![], surfaces: HashMap::new(), _token: token, gamma_fd, gamma: HashMap::new() });
    scan_connectors(state, true);
    if state.outputs.is_empty() {
        return Err("no connected monitors found".into());
    }
    Ok(())
}

fn apply_device_cfg(d: &mut smithay::reexports::input::Device, cfg: &crate::config::Config) {
    let _ = d.config_tap_set_enabled(cfg.input.tap_to_click);
    let _ = d.config_dwt_set_enabled(true);
    let _ = d.config_scroll_set_natural_scroll_enabled(cfg.input.natural_scroll);
    let _ = d.config_accel_set_speed(cfg.input.pointer_accel.clamp(-1.0, 1.0));
}

/// Read monitor make/model from the connector's EDID blob.
fn edid_names(dev: &impl ControlDevice, conn: connector::Handle) -> (String, String) {
    let Ok(props) = dev.get_properties(conn) else { return Default::default() };
    let (ids, vals) = props.as_props_and_values();
    for (id, val) in ids.iter().zip(vals) {
        let Ok(info) = dev.get_property(*id) else { continue };
        if info.name().to_bytes() != b"EDID" || *val == 0 {
            continue;
        }
        let Ok(edid) = dev.get_property_blob(*val) else { break };
        return parse_edid(&edid);
    }
    Default::default()
}

pub fn parse_edid(e: &[u8]) -> (String, String) {
    if e.len() < 128 || e[0..8] != [0, 255, 255, 255, 255, 255, 255, 0] {
        return Default::default();
    }
    let id = u16::from_be_bytes([e[8], e[9]]);
    let pnp: String = [(id >> 10) & 31, (id >> 5) & 31, id & 31].iter().map(|c| (b'@' + *c as u8) as char).collect();
    let make = match pnp.as_str() {
        "SAM" | "SEC" => "Samsung",
        "GSM" => "LG",
        "DEL" => "Dell",
        "AUS" => "ASUS",
        "ACR" => "Acer",
        "AOC" => "AOC",
        "BNQ" => "BenQ",
        "HWP" | "HPN" => "HP",
        "LEN" => "Lenovo",
        "MSI" | "MST" => "MSI",
        "PHL" => "Philips",
        "VSC" => "ViewSonic",
        "GBT" => "Gigabyte",
        "IVM" => "iiyama",
        "SNY" => "Sony",
        "APP" => "Apple",
        "BOE" => "BOE",
        "AUO" => "AU Optronics",
        "CMN" => "Innolux",
        "SHP" => "Sharp",
        "LGD" => "LG Display",
        "NCP" => "Najing CEC Panda",
        "XMI" => "Xiaomi",
        _ => "",
    }
    .to_string();
    let make = if make.is_empty() { pnp } else { make };
    let mut model = String::new();
    for d in [54usize, 72, 90, 108] {
        let b = &e[d..d + 18];
        if b[0..3] == [0, 0, 0] && b[3] == 0xFC {
            model = b[5..18].iter().take_while(|c| **c != b'\n').map(|c| *c as char).collect::<String>().trim().to_string();
        }
    }
    (make, model)
}

/// Sync DRM outputs with what's connected and with `[[monitors]]`:
/// hotplug, enable/disable and mode changes all go through here.
/// `probe` makes the kernel re-probe connectors (startup / hotplug only: it can
/// be slow or flicker some monitors, and config reloads happen often).
pub fn scan_connectors(state: &mut CryState, probe: bool) {
    let Backend::Udev(mut u) = std::mem::replace(&mut state.backend, Backend::None) else { return };
    let dev = u.manager.device();
    let Ok(res) = dev.resource_handles() else {
        state.backend = Backend::Udev(u);
        return;
    };

    let mut connected = vec![];
    for c in res.connectors() {
        if let Ok(info) = dev.get_connector(*c, probe) {
            if info.state() == connector::State::Connected && !info.modes().is_empty() {
                connected.push(info);
            }
        }
    }
    let name_of = |info: &connector::Info| format!("{}-{}", info.interface().as_str(), info.interface_id());

    // what every connected monitor can do (for the settings app)
    let mut monitors = vec![];
    for info in &connected {
        let (make, model) = edid_names(dev, info.handle());
        let (w, h) = info.size().unwrap_or((0, 0));
        let mut modes: Vec<cry_common::ipc::ModeInfo> = vec![];
        for m in info.modes() {
            let wm = WlMode::from(*m);
            let mi = cry_common::ipc::ModeInfo {
                w: wm.size.w,
                h: wm.size.h,
                refresh: wm.refresh as u32,
                preferred: m.mode_type().contains(ModeTypeFlags::PREFERRED),
            };
            match modes.iter_mut().find(|x| x.w == mi.w && x.h == mi.h && x.refresh == mi.refresh) {
                Some(x) => x.preferred |= mi.preferred,
                None => modes.push(mi),
            }
        }
        modes.sort_by(|a, b| (b.w * b.h, b.refresh).cmp(&(a.w * a.h, a.refresh)));
        monitors.push(cry_common::ipc::OutputInfo {
            name: name_of(info),
            make,
            model,
            internal: matches!(info.interface(), connector::Interface::EmbeddedDisplayPort | connector::Interface::LVDS | connector::Interface::DSI),
            width_mm: w as i32,
            height_mm: h as i32,
            modes,
            ..Default::default()
        });
    }

    // which ones should be on (never all off)
    let wanted = |name: &str| state.cfg.monitor(name).is_none_or(|m| m.enabled);
    let mut enabled: Vec<bool> = connected.iter().map(|i| wanted(&name_of(i))).collect();
    if !enabled.iter().any(|e| *e) {
        if let Some(first) = enabled.first_mut() {
            *first = true;
        }
    }
    // the DRM mode each enabled monitor should use
    let pick = |info: &connector::Info| -> control::Mode {
        let want = state.cfg.monitor(&name_of(info)).map(|m| m.mode.clone()).unwrap_or_default();
        let infos: Vec<cry_common::ipc::ModeInfo> = info
            .modes()
            .iter()
            .map(|m| {
                let wm = WlMode::from(*m);
                cry_common::ipc::ModeInfo { w: wm.size.w, h: wm.size.h, refresh: wm.refresh as u32, preferred: m.mode_type().contains(ModeTypeFlags::PREFERRED) }
            })
            .collect();
        cry_common::ipc::pick_mode(&infos, &want).map(|i| info.modes()[i]).unwrap_or(info.modes()[0])
    };

    // removed or switched-off monitors
    let gone: Vec<crtc::Handle> = u
        .surfaces
        .iter()
        .filter(|(_, s)| !connected.iter().zip(&enabled).any(|(c, on)| *on && c.handle() == s.connector))
        .map(|(c, _)| *c)
        .collect();
    let mut removed = vec![];
    for c in gone {
        if let Some(s) = u.surfaces.remove(&c) {
            tracing::info!("monitor {} off", s.output.name());
            state.dh.remove_global::<CryState>(s.global);
            removed.push(s.output);
        }
    }

    // mode changes on monitors that stay on
    let mut changed = false;
    for (info, on) in connected.iter().zip(&enabled) {
        if !on {
            continue;
        }
        let Some(s) = u.surfaces.values_mut().find(|s| s.connector == info.handle()) else { continue };
        let mode = pick(info);
        if mode == s.mode {
            continue;
        }
        match s.drm.use_mode(mode, &mut u.renderer, &DrmOutputRenderElements::<GlesRenderer, CryElement>::default()) {
            Ok(()) => {
                let wl = WlMode::from(mode);
                tracing::info!("monitor {}: now {}x{}@{}", s.output.name(), wl.size.w, wl.size.h, wl.refresh as f64 / 1000.0);
                s.output.change_current_state(Some(wl), None, None, None);
                s.mode = mode;
                s.redraw = true;
                changed = true;
            }
            Err(e) => tracing::error!("monitor {}: could not switch mode: {e}", s.output.name()),
        }
    }

    // new / switched-on monitors
    let mut added = vec![];
    for (info, on) in connected.iter().zip(&enabled) {
        if !on || u.surfaces.values().any(|s| s.connector == info.handle()) {
            continue;
        }
        let used: Vec<crtc::Handle> = u.surfaces.keys().copied().collect();
        let dev = u.manager.device();
        let crtc = info
            .encoders()
            .iter()
            .filter_map(|e| dev.get_encoder(*e).ok())
            .flat_map(|e| res.filter_crtcs(e.possible_crtcs()))
            .find(|c| !used.contains(c));
        let Some(crtc) = crtc else {
            tracing::warn!("no free CRTC for connector {:?}", info.handle());
            continue;
        };
        let mode = pick(info);
        let name = name_of(info);
        let m = monitors.iter().find(|m| m.name == name);
        let (w, h) = info.size().unwrap_or((0, 0));
        let output = Output::new(
            name.clone(),
            PhysicalProperties {
                size: (w as i32, h as i32).into(),
                subpixel: Subpixel::Unknown,
                make: m.map(|m| m.make.clone()).filter(|s| !s.is_empty()).unwrap_or_else(|| "Unknown".into()),
                model: m.map(|m| m.model.clone()).filter(|s| !s.is_empty()).unwrap_or_else(|| "Unknown".into()),
            },
        );
        let wl_mode = WlMode::from(mode);
        output.set_preferred(wl_mode);
        output.change_current_state(Some(wl_mode), None, None, None);
        let global = output.create_global::<CryState>(&state.dh);

        let drm = u.manager.initialize_output::<_, CryElement>(
            crtc,
            mode,
            &[info.handle()],
            &output,
            None,
            &mut u.renderer,
            &DrmOutputRenderElements::default(),
        );
        match drm {
            Ok(drm) => {
                tracing::info!("monitor {name}: {}x{}@{}", wl_mode.size.w, wl_mode.size.h, wl_mode.refresh / 1000);
                u.surfaces.insert(
                    crtc,
                    Surf { output: output.clone(), drm, global, queued: false, scheduled: false, redraw: true, connector: info.handle(), mode },
                );
                added.push(output);
            }
            Err(e) => {
                tracing::error!("failed to set up {name}: {e}");
                state.dh.remove_global::<CryState>(global);
            }
        }
    }

    state.backend = Backend::Udev(u);
    state.monitors = monitors;
    for o in removed {
        state.remove_output(&o);
    }
    for o in added {
        state.add_output(&o);
    }
    // positions may have changed even if nothing was added/removed
    state.layout_outputs();
    if changed {
        state.wall_req.clear();
    }
    schedule_all(state);
}

/// Idle: DPMS off on every monitor. `render_surface` stays away until
/// `unblank`, since queueing a frame would switch the monitor back on.
pub fn blank(state: &mut CryState) {
    let Backend::Udev(u) = &mut state.backend else { return };
    for s in u.surfaces.values_mut() {
        if let Err(e) = s.drm.with_compositor(|c| c.clear()) {
            tracing::warn!("screen off: {e:?}");
        }
        // a frame in flight never gets its vblank now
        s.queued = false;
        s.scheduled = false;
        s.redraw = true;
    }
}

/// Monitors back on: the next queued frame re-enables each CRTC.
pub fn unblank(state: &mut CryState) {
    if let Backend::Udev(u) = &mut state.backend {
        for s in u.surfaces.values_mut() {
            s.queued = false;
            s.scheduled = false;
        }
        // a modeset can drop the gamma ramp
        u.gamma.clear();
    }
    schedule_all(state);
    state.update_night();
}

/// Ask every monitor to redraw at its next opportunity.
pub fn schedule_all(state: &mut CryState) {
    let Backend::Udev(u) = &mut state.backend else { return };
    let mut to_schedule = vec![];
    for (crtc, s) in u.surfaces.iter_mut() {
        if s.queued {
            s.redraw = true;
        } else if !s.scheduled {
            s.scheduled = true;
            to_schedule.push(*crtc);
        }
    }
    for crtc in to_schedule {
        state.lh.insert_idle(move |state| render_surface(state, crtc));
    }
}

fn vblank(state: &mut CryState, crtc: crtc::Handle) {
    let Backend::Udev(u) = &mut state.backend else { return };
    let Some(s) = u.surfaces.get_mut(&crtc) else { return };
    if let Err(e) = s.drm.frame_submitted() {
        tracing::warn!("frame_submitted: {e:?}");
    }
    s.queued = false;
    let again = s.redraw || state.animating;
    if again && !s.scheduled {
        s.scheduled = true;
        render_surface(state, crtc);
    }
}

fn render_surface(state: &mut CryState, crtc: crtc::Handle) {
    let Backend::Udev(mut u) = std::mem::replace(&mut state.backend, Backend::None) else { return };
    let Some(output) = u.surfaces.get(&crtc).map(|s| s.output.clone()) else {
        state.backend = Backend::Udev(u);
        return;
    };
    if let Some(s) = u.surfaces.get_mut(&crtc) {
        s.scheduled = false;
        if s.queued || !u.session.is_active() || state.blanked {
            s.redraw = true;
            state.backend = Backend::Udev(u);
            return;
        }
    }
    state.tick();
    if let Some(p) = state.pending_shot.take() {
        if let Err(e) = render::screenshot(state, &mut u.renderer, &output, &p) {
            tracing::error!("screenshot failed: {e}");
        }
    }
    let elements = render::output_elements(state, &mut u.renderer, &output, true);
    let clear = render::clear_color(state);
    let s = u.surfaces.get_mut(&crtc).unwrap();
    match s.drm.render_frame(&mut u.renderer, &elements, clear, FrameFlags::DEFAULT) {
        Ok(res) => {
            s.redraw = false;
            if !res.is_empty {
                match s.drm.queue_frame(()) {
                    Ok(()) => s.queued = true,
                    Err(e) => tracing::warn!("queue_frame: {e:?}"),
                }
            }
        }
        Err(e) => tracing::warn!("render_frame: {e:?}"),
    }
    state.backend = Backend::Udev(u);
    render::send_frames(state, &output);
    render::post_render(state);
}

/// Write red/green/blue gains (1.0 = untouched) as gamma ramps on every monitor.
pub fn set_gains(u: &mut UdevData, gains: [f64; 3]) {
    if !u.session.is_active() {
        return;
    }
    let crtcs: Vec<crtc::Handle> = u.surfaces.keys().copied().collect();
    for c in crtcs {
        if u.gamma.get(&c) == Some(&gains) {
            continue;
        }
        let n = match u.gamma_fd.get_crtc(c) {
            Ok(info) => info.gamma_length() as usize,
            Err(e) => {
                tracing::debug!("gamma: {e}");
                continue;
            }
        };
        if n < 2 {
            continue;
        }
        let ramp = |g: f64| -> Vec<u16> { (0..n).map(|i| ((i as f64 / (n - 1) as f64) * g * 65535.0).round().clamp(0.0, 65535.0) as u16).collect() };
        let (r, g, b) = (ramp(gains[0]), ramp(gains[1]), ramp(gains[2]));
        match u.gamma_fd.set_gamma(c, &r, &g, &b) {
            Ok(()) => {
                u.gamma.insert(c, gains);
            }
            Err(e) => tracing::warn!("night light: setting gamma failed: {e}"),
        }
    }
}
