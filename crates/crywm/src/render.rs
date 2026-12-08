//! Rendering: gradient wallpaper, rounded windows, glowing borders, soft
//! shadows and the cursor. All done with tiny GLES shaders, damage-tracked.

use std::time::Duration;

use smithay::{
    backend::{
        allocator::Fourcc,
        renderer::{
            element::{
                memory::{MemoryRenderBuffer, MemoryRenderBufferRenderElement},
                surface::{render_elements_from_surface_tree, WaylandSurfaceRenderElement},
                utils::RescaleRenderElement,
                AsRenderElements, Element, Id, Kind, RenderElement, UnderlyingStorage,
            },
            gles::{
                element::PixelShaderElement, GlesError, GlesFrame, GlesPixelProgram, GlesRenderer, GlesTexProgram,
                Uniform, UniformName, UniformType,
            },
            utils::{CommitCounter, DamageSet, OpaqueRegions},
        },
    },
    desktop::{layer_map_for_output, PopupManager},
    input::pointer::{CursorImageAttributes, CursorImageStatus},
    output::Output,
    reexports::wayland_server::Resource,
    utils::{Buffer, Logical, Physical, Point, Rectangle, Scale, Size, Transform},
    wayland::{compositor::with_states, shell::wlr_layer::Layer},
};

use crate::{
    config::parse_color,
    state::{wd, CryState},
};

// ───────────── shaders ─────────────

const BG_SHADER: &str = r#"
precision mediump float;
varying vec2 v_coords;
uniform vec2 size;
uniform float alpha;
uniform vec4 u_c1;
uniform vec4 u_c2;
uniform vec4 u_accent;

float hash(vec2 p) { return fract(sin(dot(p, vec2(12.9898, 78.233))) * 43758.5453); }

void main() {
    vec2 uv = v_coords;
    float t = clamp(uv.y * 0.85 + uv.x * 0.15, 0.0, 1.0);
    vec3 col = mix(u_c1.rgb, u_c2.rgb, t);
    // a soft accent glow in the top-left corner
    float aspect = size.x / max(size.y, 1.0);
    vec2 g = (uv - vec2(0.12, 0.0)) * vec2(aspect, 1.0);
    col += u_accent.rgb * 0.10 * exp(-dot(g, g) * 2.2);
    // vignette
    vec2 c = uv - 0.5;
    col *= 1.0 - dot(c, c) * 0.55;
    // dithering kills banding
    col += (hash(uv * size) - 0.5) / 255.0;
    gl_FragColor = vec4(col, 1.0) * alpha;
}
"#;

const BORDER_SHADER: &str = r#"
precision mediump float;
varying vec2 v_coords;
uniform vec2 size;
uniform float alpha;
uniform vec4 u_color;
uniform float u_radius;
uniform float u_border;
uniform float u_margin;
uniform float u_shadow;
uniform float u_fade;
uniform vec4 u_color2;
uniform float u_angle;
uniform float u_grad;
uniform vec4 u_glow;

float rbox(vec2 p, vec2 b, float r) {
    vec2 q = abs(p) - b + r;
    return length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - r;
}

void main() {
    vec2 p = v_coords * size - size * 0.5;
    vec2 ho = size * 0.5 - vec2(u_margin);
    float ro = u_radius + u_border;
    float d_out = rbox(p, ho, ro);
    float d_in = rbox(p, ho - vec2(u_border), u_radius);
    float ring = (1.0 - smoothstep(-0.5, 0.5, d_out)) * smoothstep(-0.5, 0.5, d_in);
    if (u_border <= 0.0) ring = 0.0;

    // soft drop shadow, offset slightly downward
    float sh = 0.0;
    if (u_margin > 0.0) {
        float ds = rbox(p - vec2(0.0, u_margin * 0.18), ho, ro);
        float k = 1.0 - smoothstep(-u_margin * 0.3, u_margin * 0.85, ds);
        sh = u_shadow * k * k * step(0.0, d_out);
    }
    vec4 c = u_color;
    if (u_grad > 0.5) {
        vec2 dir = vec2(cos(u_angle), sin(u_angle));
        float t = clamp(dot(v_coords - 0.5, dir) + 0.5, 0.0, 1.0);
        c = mix(u_color, u_color2, t);
    }
    vec4 border = vec4(c.rgb * c.a, c.a) * ring;
    vec4 shadow = vec4(u_glow.rgb * sh, sh) * (1.0 - ring);
    gl_FragColor = (border + shadow) * alpha * u_fade;
}
"#;

const ROUND_SHADER: &str = r#"
//_DEFINES_
#if defined(EXTERNAL)
#extension GL_OES_EGL_image_external : require
#endif
precision mediump float;
#if defined(EXTERNAL)
uniform samplerExternalOES tex;
#else
uniform sampler2D tex;
#endif
uniform float alpha;
varying vec2 v_coords;
#if defined(DEBUG_FLAGS)
uniform float tint;
#endif
uniform vec2 u_size;
uniform vec4 u_geo;
uniform float u_radius;
uniform float u_dim;

float rbox(vec2 p, vec2 b, float r) {
    vec2 q = abs(p) - b + r;
    return length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - r;
}

void main() {
    vec4 color = texture2D(tex, v_coords);
#if defined(NO_ALPHA)
    color = vec4(color.rgb, 1.0);
#endif
    vec2 p = v_coords * u_size;
    vec2 half_size = u_geo.zw * 0.5;
    float d = rbox(p - (u_geo.xy + half_size), half_size, u_radius);
    color.rgb *= 1.0 - u_dim;
    color *= (1.0 - smoothstep(-0.5, 0.5, d)) * alpha;
#if defined(DEBUG_FLAGS)
    if (tint == 1.0)
        color = vec4(0.0, 0.2, 0.0, 0.2) + color * 0.8;
#endif
    gl_FragColor = color;
}
"#;

#[derive(Clone, Debug)]
pub struct Shaders {
    pub bg: GlesPixelProgram,
    pub border: GlesPixelProgram,
    pub round: GlesTexProgram,
}

impl Shaders {
    pub fn compile(r: &mut GlesRenderer) -> Result<Shaders, GlesError> {
        let bg = r.compile_custom_pixel_shader(
            BG_SHADER,
            &[
                UniformName::new("u_c1", UniformType::_4f),
                UniformName::new("u_c2", UniformType::_4f),
                UniformName::new("u_accent", UniformType::_4f),
            ],
        )?;
        let border = r.compile_custom_pixel_shader(
            BORDER_SHADER,
            &[
                UniformName::new("u_color", UniformType::_4f),
                UniformName::new("u_radius", UniformType::_1f),
                UniformName::new("u_border", UniformType::_1f),
                UniformName::new("u_margin", UniformType::_1f),
                UniformName::new("u_shadow", UniformType::_1f),
                UniformName::new("u_fade", UniformType::_1f),
                UniformName::new("u_color2", UniformType::_4f),
                UniformName::new("u_angle", UniformType::_1f),
                UniformName::new("u_grad", UniformType::_1f),
                UniformName::new("u_glow", UniformType::_4f),
            ],
        )?;
        let round = r.compile_custom_texture_shader(
            ROUND_SHADER,
            &[
                UniformName::new("u_size", UniformType::_2f),
                UniformName::new("u_geo", UniformType::_4f),
                UniformName::new("u_radius", UniformType::_1f),
                UniformName::new("u_dim", UniformType::_1f),
            ],
        )?;
        Ok(Shaders { bg, border, round })
    }
}

// ───────────── rounded-corner wrapper around a surface element ─────────────

#[derive(Debug)]
pub struct RoundedElement {
    inner: WaylandSurfaceRenderElement<GlesRenderer>,
    program: GlesTexProgram,
    /// window geometry in output-relative physical pixels
    geo: Rectangle<i32, Physical>,
    radius: f32,
    dim: f32,
}

impl Element for RoundedElement {
    fn id(&self) -> &Id {
        self.inner.id()
    }
    fn current_commit(&self) -> CommitCounter {
        self.inner.current_commit()
    }
    fn src(&self) -> Rectangle<f64, Buffer> {
        self.inner.src()
    }
    fn geometry(&self, scale: Scale<f64>) -> Rectangle<i32, Physical> {
        self.inner.geometry(scale)
    }
    fn location(&self, scale: Scale<f64>) -> Point<i32, Physical> {
        self.inner.location(scale)
    }
    fn transform(&self) -> Transform {
        self.inner.transform()
    }
    fn damage_since(&self, scale: Scale<f64>, commit: Option<CommitCounter>) -> DamageSet<i32, Physical> {
        self.inner.damage_since(scale, commit)
    }
    fn opaque_regions(&self, scale: Scale<f64>) -> OpaqueRegions<i32, Physical> {
        // keep the opaque middle (big perf win), drop the rounded corners
        let g = self.inner.geometry(scale);
        let r = self.radius.ceil() as i32;
        let clip = Rectangle::new(
            self.geo.loc + Point::from((r, r)) - g.loc,
            Size::from(((self.geo.size.w - 2 * r).max(0), (self.geo.size.h - 2 * r).max(0))),
        );
        self.inner
            .opaque_regions(scale)
            .into_iter()
            .filter_map(|o| o.intersection(clip))
            .collect()
    }
    fn alpha(&self) -> f32 {
        self.inner.alpha()
    }
    fn kind(&self) -> Kind {
        self.inner.kind()
    }
}

impl RenderElement<GlesRenderer> for RoundedElement {
    fn draw(
        &self,
        frame: &mut GlesFrame<'_, '_>,
        src: Rectangle<f64, Buffer>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
        opaque_regions: &[Rectangle<i32, Physical>],
    ) -> Result<(), GlesError> {
        let rel = self.geo.loc - dst.loc;
        frame.override_default_tex_program(
            self.program.clone(),
            vec![
                Uniform::new("u_size", (dst.size.w as f32, dst.size.h as f32)),
                Uniform::new("u_geo", (rel.x as f32, rel.y as f32, self.geo.size.w as f32, self.geo.size.h as f32)),
                Uniform::new("u_radius", self.radius),
                Uniform::new("u_dim", self.dim),
            ],
        );
        let r = RenderElement::<GlesRenderer>::draw(&self.inner, frame, src, dst, damage, opaque_regions);
        frame.clear_tex_program_override();
        r
    }
    fn underlying_storage(&self, _renderer: &mut GlesRenderer) -> Option<UnderlyingStorage<'_>> {
        None // never scan out directly: the corners must be clipped
    }
}

smithay::backend::renderer::element::render_elements! {
    pub CryElement<=GlesRenderer>;
    Surface=WaylandSurfaceRenderElement<GlesRenderer>,
    Rounded=RoundedElement,
    Shader=PixelShaderElement,
    Memory=MemoryRenderBufferRenderElement<GlesRenderer>,
    PopRounded=RescaleRenderElement<RoundedElement>,
    PopShader=RescaleRenderElement<PixelShaderElement>,
    PopSurface=RescaleRenderElement<WaylandSurfaceRenderElement<GlesRenderer>>,
}

// ───────────── cursor ─────────────

pub struct Cursor {
    pub buffer: MemoryRenderBuffer,
    pub hotspot: Point<i32, Logical>,
}

impl Cursor {
    /// A named cursor ("pointer", "text", "nwse-resize", ...) from the theme, trying alternative names.
    pub fn load_named(theme: &str, size: u32, names: &[&str]) -> Option<Cursor> {
        let t = xcursor::CursorTheme::load(theme);
        let img = names
            .iter()
            .find_map(|n| t.load_icon(n))
            .and_then(|p| std::fs::read(p).ok())
            .and_then(|d| xcursor::parser::parse_xcursor(&d))
            .and_then(|imgs| imgs.into_iter().min_by_key(|i| (i.size as i32 - size as i32).abs()))?;
        Some(Cursor {
            buffer: MemoryRenderBuffer::from_slice(&img.pixels_rgba, Fourcc::Argb8888, (img.width as i32, img.height as i32), 1, Transform::Normal, None),
            hotspot: (img.xhot as i32, img.yhot as i32).into(),
        })
    }

    pub fn load(theme: &str, size: u32) -> Cursor {
        let img = xcursor::CursorTheme::load(theme)
            .load_icon("left_ptr")
            .or_else(|| xcursor::CursorTheme::load(theme).load_icon("default"))
            .or_else(|| xcursor::CursorTheme::load("default").load_icon("left_ptr"))
            .and_then(|p| std::fs::read(p).ok())
            .and_then(|d| xcursor::parser::parse_xcursor(&d))
            .and_then(|imgs| {
                imgs.into_iter()
                    .min_by_key(|i| (i.size as i32 - size as i32).abs())
            });
        match img {
            Some(i) => Cursor {
                buffer: MemoryRenderBuffer::from_slice(
                    &i.pixels_rgba,
                    Fourcc::Argb8888,
                    (i.width as i32, i.height as i32),
                    1,
                    Transform::Normal,
                    None,
                ),
                hotspot: (i.xhot as i32, i.yhot as i32).into(),
            },
            None => Self::fallback(),
        }
    }

    /// A tiny built-in arrow for systems without any cursor theme.
    fn fallback() -> Cursor {
        const W: usize = 12;
        const H: usize = 18;
        let mut px = vec![0u8; W * H * 4];
        for y in 0..H {
            let row_w = (y * 2 / 3 + 1).min(W);
            for x in 0..row_w.min(if y > 13 { 0 } else { W }) {
                let edge = x == 0 || x + 1 == row_w || y == 13;
                let v = if edge { 0u8 } else { 255u8 };
                let i = (y * W + x) * 4;
                px[i..i + 4].copy_from_slice(&[v, v, v, 255]);
            }
        }
        Cursor {
            buffer: MemoryRenderBuffer::from_slice(&px, Fourcc::Argb8888, (W as i32, H as i32), 1, Transform::Normal, None),
            hotspot: (0, 0).into(),
        }
    }
}

// ───────────── frame building ─────────────

fn col_u(c: [f32; 4]) -> [u32; 4] {
    c.map(|v| v.to_bits())
}

/// Build every element for one output, front-to-back.
pub fn output_elements(state: &mut CryState, r: &mut GlesRenderer, output: &Output, draw_cursor: bool) -> Vec<CryElement> {
    let mut out: Vec<CryElement> = Vec::new();
    let Some(og) = state.space.output_geometry(output) else { return out };
    let scale = Scale::from(output.current_scale().fractional_scale());
    let Some(shaders) = state.shaders.clone() else { return out };
    let wsi = state.outputs.iter().find(|(o, _)| o == output).map(|(_, w)| *w).unwrap_or(0);
    let has_fullscreen = state.workspaces[wsi].windows.iter().any(|w| wd(w).fullscreen);

    // cursor
    if draw_cursor && og.to_f64().contains(state.pointer_pos) {
        let rel = state.pointer_pos - og.loc.to_f64();
        match &state.cursor_status {
            CursorImageStatus::Hidden => {}
            CursorImageStatus::Surface(s) if s.is_alive() => {
                let hot = with_states(s, |st| {
                    st.data_map
                        .get::<std::sync::Mutex<CursorImageAttributes>>()
                        .map(|a| a.lock().unwrap().hotspot)
                        .unwrap_or_default()
                });
                let p = (rel - hot.to_f64()).to_physical(scale).to_i32_round();
                out.extend(
                    render_elements_from_surface_tree::<_, WaylandSurfaceRenderElement<GlesRenderer>>(r, s, p, scale, 1.0, Kind::Cursor)
                        .into_iter()
                        .map(CryElement::Surface),
                );
            }
            status => {
                let icon = match status {
                    CursorImageStatus::Named(i) => *i,
                    _ => smithay::input::pointer::CursorIcon::Default,
                };
                // a compositor grab (move/resize) overrides what the client asked for
                let icon = state.grab_cursor.unwrap_or(icon);
                let cur = state.named_cursor(icon);
                let p = (rel - cur.hotspot.to_f64()).to_physical(scale);
                if let Ok(e) = MemoryRenderBufferRenderElement::from_buffer(r, p, &cur.buffer, None, None, None, Kind::Cursor) {
                    out.push(CryElement::Memory(e));
                }
            }
        }
    }

    let layer_elems = |r: &mut GlesRenderer, layer: Layer, out: &mut Vec<CryElement>| {
        let map = layer_map_for_output(output);
        for l in map.layers_on(layer).rev() {
            let Some(g) = map.layer_geometry(l) else { continue };
            let p = g.loc.to_physical_precise_round(scale);
            out.extend(
                AsRenderElements::<GlesRenderer>::render_elements::<WaylandSurfaceRenderElement<GlesRenderer>>(l, r, p, scale, 1.0)
                    .into_iter()
                    .map(CryElement::Surface),
            );
        }
    };

    // locked: the lock surface and nothing else (no notifications, bar or windows)
    if state.locked.is_some() {
        if let Some(ls) = state.lock_surface(output).cloned() {
            out.extend(
                render_elements_from_surface_tree::<_, WaylandSurfaceRenderElement<GlesRenderer>>(r, ls.wl_surface(), (0, 0), scale, 1.0, Kind::Unspecified)
                    .into_iter()
                    .map(CryElement::Surface),
            );
        }
        state.lock_drawn(output);
        return out;
    }

    layer_elems(r, Layer::Overlay, &mut out);
    // X11 menus / tooltips (override-redirect) above everything else
    for w in state.x11_or.iter().rev() {
        let Some(x) = w.x11_surface() else { continue };
        let Some(s) = x.wl_surface() else { continue };
        let g = x.geometry();
        if !g.overlaps(og) {
            continue;
        }
        let p = (g.loc - og.loc).to_physical_precise_round(scale);
        out.extend(
            render_elements_from_surface_tree::<_, WaylandSurfaceRenderElement<GlesRenderer>>(r, &s, p, scale, 1.0, Kind::Unspecified)
                .into_iter()
                .map(CryElement::Surface),
        );
    }
    // app menus (xdg popups) go here, above every window: a menu hanging over a
    // neighbour must not be covered by it (filled in after the window loop)
    let menus_at = out.len();
    let mut menus: Vec<CryElement> = Vec::new();
    if !has_fullscreen {
        layer_elems(r, Layer::Top, &mut out);
    }

    // windows, top of the stack first
    let look = state.cfg.look.clone();
    let active = parse_color(&look.active);
    let active2 = if look.active_gradient.trim().is_empty() { active } else { parse_color(&look.active_gradient) };
    let gradient = !look.active_gradient.trim().is_empty();
    let inactive = parse_color(&look.inactive);
    let focused = state.workspaces[wsi].focused.clone();
    let dur = Duration::from_millis(look.anim_ms.max(1));
    let secs = state.start.elapsed().as_secs_f32();
    let angle = (look.gradient_angle + look.gradient_spin * secs).to_radians();
    let wins: Vec<_> = state.space.elements_for_output(output).rev().cloned().collect();
    for w in wins {
        let Some(surf) = smithay::wayland::seat::WaylandFocus::wl_surface(&w).map(|s| s.into_owned()) else { continue };
        let Some(loc) = state.space.element_location(&w) else { continue };
        let geo = w.geometry();
        if geo.size.w <= 0 {
            continue;
        }
        let mut d = wd(&w);
        let fs = d.fullscreen;
        let bare = fs || d.bare;
        let is_focused = focused.as_ref() == Some(&w);
        let progress = |o: Option<std::time::Instant>| match (look.animations, o) {
            (true, Some(o)) => crate::state::ease_out_cubic(o.elapsed().as_secs_f64() / dur.as_secs_f64()) as f32,
            _ => 1.0,
        };
        let open_p = progress(d.opened);
        let fade = if look.open_animation == "none" { 1.0 } else { open_p } * progress(d.ws_fade);
        let opacity = d.opacity.unwrap_or(if is_focused { 1.0 } else { look.inactive_opacity.clamp(0.05, 1.0) });
        let alpha = fade * opacity;
        let dim = if is_focused || fs { 0.0 } else { look.dim_inactive.clamp(0.0, 0.9) };
        // "pop": grow from 85% around the window center
        let pop = if look.animations && look.open_animation == "pop" && open_p < 1.0 {
            let e = crate::state::curve(&look.curve, open_p as f64);
            Some(0.85 + 0.15 * e)
        } else {
            None
        };
        let rel_loc = loc - og.loc; // where window geometry sits, output-relative
        let render_loc = (rel_loc - geo.loc).to_physical_precise_round(scale);
        let center: Point<i32, Physical> = (rel_loc + Point::from((geo.size.w / 2, geo.size.h / 2))).to_physical_precise_round(scale);

        // popups above their parent
        let surf = &surf;
        for (popup, off) in PopupManager::popups_for_surface(surf) {
            let o = (geo.loc + off - popup.geometry().loc).to_physical_precise_round(scale);
            menus.extend(
                render_elements_from_surface_tree::<_, WaylandSurfaceRenderElement<GlesRenderer>>(
                    r, popup.wl_surface(), render_loc + o, scale, fade, Kind::Unspecified,
                )
                .into_iter()
                .map(CryElement::Surface),
            );
        }

        let elems: Vec<WaylandSurfaceRenderElement<GlesRenderer>> =
            render_elements_from_surface_tree(r, surf, render_loc, scale, alpha, Kind::Unspecified);
        let radius = if bare { 0 } else { look.radius.max(0) };
        if fs {
            // fullscreen: untouched, so it can be scanned out directly
            out.extend(elems.into_iter().map(CryElement::Surface));
        } else {
            let pgeo = Rectangle::new(rel_loc, geo.size).to_physical_precise_round(scale);
            let rad = (radius as f64 * scale.x) as f32;
            for e in elems {
                let el = RoundedElement { inner: e, program: shaders.round.clone(), geo: pgeo, radius: rad, dim };
                out.push(match pop {
                    Some(s) => CryElement::PopRounded(RescaleRenderElement::from_element(el, center, s)),
                    None => CryElement::Rounded(el),
                });
            }
        }

        // border + shadow / glow
        let border = if bare { 0 } else { look.border.max(0) };
        if !bare && (border > 0 || look.shadows) {
            let color = if is_focused { active } else { inactive };
            let color2 = if is_focused { active2 } else { inactive };
            let grad = (is_focused && gradient) as u32;
            let margin = if look.shadows { look.shadow_size.clamp(0, 96) } else { 0 };
            let ext = border + margin;
            let area = Rectangle::new(rel_loc - Point::from((ext, ext)), geo.size + Size::from((2 * ext, 2 * ext)));
            let base = look.shadow_opacity.clamp(0.0, 1.0);
            let shadow = (if is_focused { base } else { base * 0.6 }) * opacity;
            let glow = if is_focused && look.glow { active } else { [0.0, 0.0, 0.0, 1.0] };
            let ang = if grad == 1 { angle } else { 0.0 };
            let key = {
                let c = col_u(color);
                let c2 = col_u(color2);
                [c[0], c[1], c[2], c2[0] ^ c2[1].rotate_left(7) ^ c2[2].rotate_left(13), (radius as f32).to_bits(), shadow.to_bits(), alpha.to_bits(), border as u32, ang.to_bits(), grad, col_u(glow)[0] ^ col_u(glow)[1].rotate_left(5), margin as u32]
            };
            let uniforms = || {
                vec![
                    Uniform::new("u_color", (color[0], color[1], color[2], color[3])),
                    Uniform::new("u_radius", radius as f32),
                    Uniform::new("u_border", border as f32),
                    Uniform::new("u_margin", margin as f32),
                    Uniform::new("u_shadow", shadow),
                    Uniform::new("u_fade", alpha),
                    Uniform::new("u_color2", (color2[0], color2[1], color2[2], color2[3])),
                    Uniform::new("u_angle", ang),
                    Uniform::new("u_grad", grad as f32),
                    Uniform::new("u_glow", (glow[0], glow[1], glow[2], 1.0)),
                ]
            };
            let old_key = d.border_key;
            match (&mut d.border, old_key) {
                (Some(el), Some((a, k))) => {
                    if a != area {
                        el.resize(area, None);
                    }
                    if k != key {
                        el.update_uniforms(uniforms());
                    }
                }
                _ => {
                    d.border = Some(PixelShaderElement::new(shaders.border.clone(), area, None, 1.0, uniforms(), Kind::Unspecified));
                }
            }
            d.border_key = Some((area, key));
            let el = d.border.clone().unwrap();
            out.push(match pop {
                Some(s) => CryElement::PopShader(RescaleRenderElement::from_element(el, center, s)),
                None => CryElement::Shader(el),
            });
        }
    }
    out.splice(menus_at..menus_at, menus);

    layer_elems(r, Layer::Bottom, &mut out);
    layer_elems(r, Layer::Background, &mut out);

    // real wallpaper if we have one, gradient otherwise
    let size = og.size;
    let name = output.name();
    if let Some(buf) = state.wall_bufs.get(&name) {
        if let Ok(e) = MemoryRenderBufferRenderElement::from_buffer(r, (0.0, 0.0), buf, None, None, Some(size), Kind::Unspecified) {
            out.push(CryElement::Memory(e));
            return out;
        }
    }
    let bg = state.bg_elems.entry(name).or_insert_with(|| {
        let c1 = parse_color(&look.background);
        let c2 = parse_color(&look.background2);
        PixelShaderElement::new(
            shaders.bg.clone(),
            Rectangle::from_size(size),
            Some(vec![Rectangle::from_size(size)]),
            1.0,
            vec![
                Uniform::new("u_c1", (c1[0], c1[1], c1[2], 1.0)),
                Uniform::new("u_c2", (c2[0], c2[1], c2[2], 1.0)),
                Uniform::new("u_accent", (active[0], active[1], active[2], 1.0)),
            ],
            Kind::Unspecified,
        )
    });
    bg.resize(Rectangle::from_size(size), Some(vec![Rectangle::from_size(size)]));
    out.push(CryElement::Shader(bg.clone()));
    out
}

/// Tell clients on this output that a frame went out.
pub fn send_frames(state: &mut CryState, output: &Output) {
    let time = state.start.elapsed();
    if let Some(ls) = state.lock_surface(output) {
        smithay::desktop::utils::send_frames_surface_tree(ls.wl_surface(), output, time, Some(Duration::ZERO), |_, _| Some(output.clone()));
    }
    // hidden behind the lock: no frame callbacks, so they idle
    let locked = state.locked.is_some();
    for w in state.space.elements_for_output(output).chain(state.x11_or.iter()).filter(|_| !locked) {
        w.send_frame(output, time, Some(Duration::ZERO), |_, _| Some(output.clone()));
    }
    let map = layer_map_for_output(output);
    for l in map.layers().filter(|_| !locked) {
        l.send_frame(output, time, Some(Duration::ZERO), |_, _| Some(output.clone()));
    }
    drop(map);
    if let CursorImageStatus::Surface(s) = &state.cursor_status {
        smithay::desktop::utils::send_frames_surface_tree(s, output, time, Some(Duration::ZERO), |_, _| Some(output.clone()));
    }
}

/// Housekeeping after rendering.
pub fn post_render(state: &mut CryState) {
    state.space.refresh();
    state.popups.cleanup();
    for (o, _) in state.outputs.clone() {
        layer_map_for_output(&o).cleanup();
    }
    let _ = state.dh.flush_clients();
}

pub fn clear_color(state: &CryState) -> [f32; 4] {
    if state.locked.is_some() {
        return [0.0, 0.0, 0.0, 1.0];
    }
    parse_color(&state.cfg.look.background2)
}

/// Render one output offscreen into an RGBA image. Works on every backend.
pub fn grab(state: &mut CryState, r: &mut GlesRenderer, output: &Output) -> Result<image::RgbaImage, String> {
    grab_with(state, r, output, false)
}

/// Render one output offscreen, optionally with the pointer drawn in.
pub fn grab_with(state: &mut CryState, r: &mut GlesRenderer, output: &Output, cursor: bool) -> Result<image::RgbaImage, String> {
    use smithay::backend::renderer::{damage::OutputDamageTracker, Bind, ExportMem, Offscreen, TextureMapping};
    let size = output.current_mode().ok_or("output has no mode")?.size;
    let elements = output_elements(state, r, output, cursor);
    let clear = clear_color(state);
    let bsize: Size<i32, Buffer> = (size.w, size.h).into();
    let mut tex: smithay::backend::renderer::gles::GlesTexture =
        r.create_buffer(Fourcc::Abgr8888, bsize).map_err(|e| format!("{e:?}"))?;
    let mut fb = r.bind(&mut tex).map_err(|e| format!("{e:?}"))?;
    let mut dt = OutputDamageTracker::new(size, output.current_scale().fractional_scale(), Transform::Normal);
    dt.render_output(r, &mut fb, 0, &elements, clear).map_err(|e| format!("{e:?}"))?;
    let mapping = r
        .copy_framebuffer(&fb, Rectangle::from_size(bsize), Fourcc::Abgr8888)
        .map_err(|e| format!("{e:?}"))?;
    let flipped = mapping.flipped();
    let data = r.map_texture(&mapping).map_err(|e| format!("{e:?}"))?.to_vec();
    let mut img = image::RgbaImage::from_raw(size.w as u32, size.h as u32, data).ok_or("bad pixel buffer")?;
    if !flipped {
        image::imageops::flip_vertical_in_place(&mut img);
    }
    // the framebuffer may carry alpha from the clear colour; a screenshot is opaque
    for p in img.pixels_mut() {
        p.0[3] = 255;
    }
    Ok(img)
}

/// Render one output offscreen and save it as a PNG.
pub fn screenshot(state: &mut CryState, r: &mut GlesRenderer, output: &Output, path: &std::path::Path) -> Result<(), String> {
    let img = grab(state, r, output)?;
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    img.save(path).map_err(|e| e.to_string())?;
    tracing::info!("screenshot saved to {}", path.display());
    Ok(())
}
