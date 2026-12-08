//! Nested backend: run crywm as a window inside another Wayland/X11 session.

use smithay::{
    backend::{
        egl::EGLDevice,
        renderer::{damage::OutputDamageTracker, gles::GlesRenderer, ImportDma, ImportEgl, ImportMemWl},
        winit::{self, WinitEvent, WinitGraphicsBackend},
    },
    output::{Mode, Output, PhysicalProperties, Subpixel},
    reexports::calloop::EventLoop,
    utils::Transform,
    wayland::dmabuf::{DmabufFeedbackBuilder, DmabufState},
};

use crate::{
    render::{self, Shaders},
    state::{Backend, CryState},
};

pub struct WinitData {
    pub backend: WinitGraphicsBackend<GlesRenderer>,
    pub output: Output,
    pub damage: OutputDamageTracker,
}

pub fn init(event_loop: &mut EventLoop<'static, CryState>, state: &mut CryState) -> Result<(), Box<dyn std::error::Error>> {
    let (mut backend, winit) = winit::init::<GlesRenderer>()?;
    backend.window().set_title("crywm");

    let mode = Mode { size: backend.window_size(), refresh: 60_000 };
    let output = Output::new(
        "crywm-1".into(),
        PhysicalProperties { size: (0, 0).into(), subpixel: Subpixel::Unknown, make: "crywm".into(), model: "nested".into() },
    );
    let _global = output.create_global::<CryState>(&state.dh);
    output.change_current_state(Some(mode), Some(Transform::Flipped180), None, Some((0, 0).into()));
    output.set_preferred(mode);

    match Shaders::compile(backend.renderer()) {
        Ok(s) => state.shaders = Some(s),
        Err(e) => return Err(format!("shader compile failed: {e:?}").into()),
    }
    if backend.renderer().bind_wl_display(&state.dh).is_ok() {
        tracing::info!("EGL hardware acceleration enabled");
    }
    let formats = backend.renderer().dmabuf_formats();
    let node = EGLDevice::device_for_display(backend.renderer().egl_context().display())
        .ok()
        .and_then(|d| d.try_get_render_node().ok().flatten());
    if let Some(Ok(fb)) = node.map(|n| DmabufFeedbackBuilder::new(n.dev_id(), formats).build()) {
        let mut ds = DmabufState::new();
        let g = ds.create_global_with_default_feedback::<CryState>(&state.dh, &fb);
        state.dmabuf = Some((ds, g));
    }
    state.shm_state.update_formats(backend.renderer().shm_formats());

    let damage = OutputDamageTracker::from_output(&output);
    state.backend = Backend::Winit(WinitData { backend, output: output.clone(), damage });
    state.add_output(&output);

    event_loop.handle().insert_source(winit, move |event, _, state| match event {
        WinitEvent::Resized { size, .. } => {
            let Backend::Winit(w) = &mut state.backend else { return };
            let out = w.output.clone();
            out.change_current_state(Some(Mode { size, refresh: 60_000 }), None, None, None);
            state.bg_elems.clear();
            state.load_wallpapers();
            state.arrange();
        }
        WinitEvent::Input(event) => state.process_input_event(event),
        WinitEvent::Redraw => render(state),
        WinitEvent::CloseRequested => state.signal.stop(),
        _ => {}
    })?;
    Ok(())
}

fn render(state: &mut CryState) {
    let Backend::Winit(mut w) = std::mem::replace(&mut state.backend, Backend::None) else { return };
    let animating = state.tick();
    let output = w.output.clone();
    if let Some(p) = state.pending_shot.take() {
        if let Err(e) = render::screenshot(state, w.backend.renderer(), &output, &p) {
            tracing::error!("screenshot failed: {e}");
        }
    }
    let elements = render::output_elements(state, w.backend.renderer(), &output, false);
    let clear = render::clear_color(state);
    // buffer_age() spams EGL errors on some drivers; nested mode just redraws fully
    let age = 0;
    let mut damage = None;
    match w.backend.bind() {
        Ok((renderer, mut fb)) => match w.damage.render_output(renderer, &mut fb, age, &elements, clear) {
            Ok(res) => damage = res.damage.cloned(),
            Err(e) => tracing::warn!("render failed: {e:?}"),
        },
        Err(e) => tracing::warn!("bind failed: {e:?}"),
    }
    if let Some(d) = damage.filter(|d| !d.is_empty()) {
        if let Err(e) = w.backend.submit(Some(&d)) {
            tracing::warn!("submit failed: {e:?}");
        }
    }
    if animating {
        w.backend.window().request_redraw();
    }
    state.backend = Backend::Winit(w);
    render::send_frames(state, &output);
    render::post_render(state);
}
