//! Headless backend: virtual monitors rendered on the GPU with no window.
//! Useful for testing (`CRYWM_SHOT_AT`) and remote use. `--headless 1600x900,1280x1024`
//! gives two monitors; each also offers a few smaller fake modes so the
//! Display settings can be exercised.

use std::time::Duration;

use smithay::{
    backend::{
        allocator::gbm::GbmDevice,
        egl::{EGLContext, EGLDisplay},
        renderer::{gles::GlesRenderer, ImportDma, ImportEgl, ImportMemWl},
    },
    output::{Mode, Output, PhysicalProperties, Subpixel},
    reexports::calloop::{
        timer::{TimeoutAction, Timer},
        EventLoop,
    },
    utils::Transform,
    wayland::dmabuf::{DmabufFeedbackBuilder, DmabufState},
};

use cry_common::ipc::{ModeInfo, OutputInfo};

use crate::{
    render::{self, Shaders},
    state::{Backend, CryState},
};

pub struct HeadlessData {
    pub renderer: GlesRenderer,
    /// every virtual monitor, on or off
    pub outputs: Vec<Output>,
}

pub fn init(event_loop: &mut EventLoop<'static, CryState>, state: &mut CryState, sizes: &[(i32, i32)]) -> Result<(), Box<dyn std::error::Error>> {
    let node = std::fs::read_dir("/dev/dri")?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("renderD")))
        .min()
        .ok_or("no render node in /dev/dri")?;
    let file = std::fs::OpenOptions::new().read(true).write(true).open(&node)?;
    let gbm = GbmDevice::new(file)?;
    let display = unsafe { EGLDisplay::new(gbm)? };
    let mut renderer = unsafe { GlesRenderer::new(EGLContext::new(&display)?)? };

    state.shaders = Some(Shaders::compile(&mut renderer).map_err(|e| format!("shaders: {e:?}"))?);
    let _ = renderer.bind_wl_display(&state.dh);
    state.shm_state.update_formats(renderer.shm_formats());
    let dev = smithay::backend::drm::DrmNode::from_path(&node)?;
    let fb = DmabufFeedbackBuilder::new(dev.dev_id(), renderer.dmabuf_formats()).build()?;
    let mut ds = DmabufState::new();
    let g = ds.create_global_with_default_feedback::<CryState>(&state.dh, &fb);
    state.dmabuf = Some((ds, g));

    let mut outputs = vec![];
    for (i, &(w, h)) in sizes.iter().enumerate() {
        let name = format!("HEADLESS-{}", i + 1);
        let output = Output::new(
            name.clone(),
            PhysicalProperties { size: (w * 254 / 960, h * 254 / 960).into(), subpixel: Subpixel::Unknown, make: "crywm".into(), model: format!("virtual {}", i + 1) },
        );
        let _global = output.create_global::<CryState>(&state.dh);
        let mode = Mode { size: (w, h).into(), refresh: 60_000 };
        output.change_current_state(Some(mode), Some(Transform::Normal), None, Some((0, 0).into()));
        output.set_preferred(mode);
        let mut modes = vec![ModeInfo { w, h, refresh: 60_000, preferred: true }, ModeInfo { w, h, refresh: 30_000, preferred: false }];
        for (mw, mh) in [(1280, 720), (1024, 768)] {
            if mw < w {
                modes.push(ModeInfo { w: mw, h: mh, refresh: 60_000, preferred: false });
            }
        }
        state.monitors.push(OutputInfo {
            name,
            make: "crywm".into(),
            model: format!("virtual {}", i + 1),
            width_mm: w * 254 / 960,
            height_mm: h * 254 / 960,
            modes,
            ..Default::default()
        });
        outputs.push(output);
    }
    state.backend = Backend::Headless(HeadlessData { renderer, outputs });
    apply_monitors(state);

    // a steady 60 Hz "vblank" so clients and animations keep ticking
    event_loop.handle().insert_source(Timer::from_duration(Duration::from_millis(16)), |_, _, state| {
        frame(state);
        TimeoutAction::ToDuration(Duration::from_millis(16))
    })?;
    Ok(())
}

/// Turn virtual monitors on/off and switch their (fake) modes per `[[monitors]]`.
pub fn apply_monitors(state: &mut CryState) {
    let Backend::Headless(h) = &state.backend else { return };
    let all = h.outputs.clone();
    let mut on: Vec<bool> = all.iter().map(|o| state.cfg.monitor(&o.name()).is_none_or(|m| m.enabled)).collect();
    if !on.iter().any(|e| *e) {
        on[0] = true;
    }
    for (o, enabled) in all.iter().zip(&on) {
        let shown = state.outputs.iter().any(|(x, _)| x == o);
        if !enabled && shown {
            state.remove_output(o);
        }
    }
    for (o, enabled) in all.iter().zip(&on) {
        if !enabled {
            continue;
        }
        let want = state.cfg.monitor(&o.name()).map(|m| m.mode.clone()).unwrap_or_default();
        if let Some(m) = state.monitors.iter().find(|m| m.name == o.name()) {
            if let Some(i) = cry_common::ipc::pick_mode(&m.modes, &want) {
                let mi = m.modes[i];
                let mode = Mode { size: (mi.w, mi.h).into(), refresh: mi.refresh as i32 };
                if o.current_mode() != Some(mode) {
                    o.change_current_state(Some(mode), None, None, None);
                }
            }
        }
        if !state.outputs.iter().any(|(x, _)| x == o) {
            state.add_output(o);
        }
    }
    state.layout_outputs();
}

fn frame(state: &mut CryState) {
    let Backend::Headless(mut h) = std::mem::replace(&mut state.backend, Backend::None) else { return };
    state.tick();
    let shown: Vec<Output> = state.outputs.iter().map(|(o, _)| o.clone()).collect();
    if let Some(p) = state.pending_shot.take() {
        // first monitor → the given path, the others → <path>-<NAME>.png
        for (i, output) in shown.iter().enumerate() {
            let path = if i == 0 {
                p.clone()
            } else {
                p.with_file_name(format!("{}-{}.png", p.file_stem().unwrap_or_default().to_string_lossy(), output.name()))
            };
            if let Err(e) = render::screenshot(state, &mut h.renderer, output, &path) {
                tracing::error!("screenshot failed: {e}");
            }
        }
    }
    state.backend = Backend::Headless(h);
    // nothing is ever on a screen here, so a locked frame counts as shown
    if state.locked.is_some() {
        for output in &shown {
            state.lock_drawn(output);
        }
    }
    for output in &shown {
        render::send_frames(state, output);
    }
    render::post_render(state);
}
