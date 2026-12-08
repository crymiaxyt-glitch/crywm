//! wlr-screencopy (v3, shm buffers): lets other programs see the screen.
//! With xdg-desktop-portal-wlr this is what makes screen sharing work in
//! browsers, Discord, OBS ...; grim and other screenshot tools use it directly.
//!
//! Frames are copied from an offscreen render (`render::grab`), at most every
//! 33 ms. `copy_with_damage` waits until something on screen changed.

use std::time::{Duration, Instant};

use smithay::{
    output::Output,
    reexports::{
        calloop::timer::{TimeoutAction, Timer},
        wayland_server::{
            protocol::{wl_buffer::WlBuffer, wl_shm},
            Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource,
        },
    },
    utils::{Clock, Monotonic},
    wayland::shm::{with_buffer_contents, with_buffer_contents_mut},
};
use wayland_protocols_wlr::screencopy::v1::server::{
    zwlr_screencopy_frame_v1::{self, ZwlrScreencopyFrameV1},
    zwlr_screencopy_manager_v1::{self, ZwlrScreencopyManagerV1},
};

use crate::state::CryState;

/// What a frame captures: a rectangle of one output, in its pixels.
pub struct FrameInfo {
    output: Output,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    cursor: bool,
    used: std::sync::atomic::AtomicBool,
}

pub struct Pending {
    frame: ZwlrScreencopyFrameV1,
    buffer: WlBuffer,
    damage: bool,
    since: Instant,
}

pub fn init(dh: &DisplayHandle) {
    dh.create_global::<CryState, ZwlrScreencopyManagerV1, _>(3, ());
}

impl GlobalDispatch<ZwlrScreencopyManagerV1, ()> for CryState {
    fn bind(_: &mut Self, _: &DisplayHandle, _: &Client, resource: New<ZwlrScreencopyManagerV1>, _: &(), data_init: &mut DataInit<'_, Self>) {
        data_init.init(resource, ());
    }
}

/// The part of the output (in its pixels) a logical region covers.
pub fn region_px(mode: (i32, i32), scale: f64, region: Option<(i32, i32, i32, i32)>) -> Option<(i32, i32, i32, i32)> {
    let (mw, mh) = mode;
    let Some((x, y, w, h)) = region else { return Some((0, 0, mw, mh)) };
    let x0 = ((x as f64 * scale).floor() as i32).clamp(0, mw);
    let y0 = ((y as f64 * scale).floor() as i32).clamp(0, mh);
    let x1 = (((x + w) as f64 * scale).ceil() as i32).clamp(0, mw);
    let y1 = (((y + h) as f64 * scale).ceil() as i32).clamp(0, mh);
    (x1 > x0 && y1 > y0).then_some((x0, y0, x1 - x0, y1 - y0))
}

impl Dispatch<ZwlrScreencopyManagerV1, ()> for CryState {
    fn request(
        _state: &mut Self,
        _: &Client,
        _: &ZwlrScreencopyManagerV1,
        request: zwlr_screencopy_manager_v1::Request,
        _: &(),
        _: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        use zwlr_screencopy_manager_v1::Request;
        let (frame, cursor, output, region) = match request {
            Request::CaptureOutput { frame, overlay_cursor, output } => (frame, overlay_cursor, output, None),
            Request::CaptureOutputRegion { frame, overlay_cursor, output, x, y, width, height } => (frame, overlay_cursor, output, Some((x, y, width, height))),
            _ => return,
        };
        let info = Output::from_resource(&output).and_then(|o| {
            let mode = o.current_mode()?.size;
            let (x, y, w, h) = region_px((mode.w, mode.h), o.current_scale().fractional_scale(), region)?;
            Some(FrameInfo { output: o, x, y, w, h, cursor: cursor != 0, used: Default::default() })
        });
        let Some(info) = info else {
            data_init.init(frame, None).failed();
            return;
        };
        let (w, h) = (info.w, info.h);
        let f = data_init.init(frame, Some(info));
        f.buffer(wl_shm::Format::Xrgb8888, w as u32, h as u32, w as u32 * 4);
        if f.version() >= 3 {
            f.buffer_done();
        }
    }
}

impl Dispatch<ZwlrScreencopyFrameV1, Option<FrameInfo>> for CryState {
    fn request(
        state: &mut Self,
        _: &Client,
        frame: &ZwlrScreencopyFrameV1,
        request: zwlr_screencopy_frame_v1::Request,
        info: &Option<FrameInfo>,
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
        use zwlr_screencopy_frame_v1::Request;
        let (buffer, damage) = match request {
            Request::Copy { buffer } => (buffer, false),
            Request::CopyWithDamage { buffer } => (buffer, true),
            _ => return,
        };
        let Some(info) = info else {
            frame.failed();
            return;
        };
        if info.used.swap(true, std::sync::atomic::Ordering::SeqCst) {
            frame.post_error(zwlr_screencopy_frame_v1::Error::AlreadyUsed, "frame already used");
            return;
        }
        let ok = with_buffer_contents(&buffer, |_, _, d| {
            d.width == info.w && d.height == info.h && d.stride >= info.w * 4 && matches!(d.format, wl_shm::Format::Xrgb8888 | wl_shm::Format::Argb8888)
        });
        if !matches!(ok, Ok(true)) {
            frame.post_error(zwlr_screencopy_frame_v1::Error::InvalidBuffer, "need an shm buffer of the advertised size and format");
            return;
        }
        state.screencopy.push(Pending { frame: frame.clone(), buffer, damage, since: Instant::now() });
        state.screencopy_schedule();
    }
}

impl CryState {
    fn screencopy_schedule(&mut self) {
        if self.screencopy_timer {
            return;
        }
        self.screencopy_timer = true;
        // the first frame right away, then at most ~30 per second
        let _ = self.lh.insert_source(Timer::immediate(), |_, _, st| {
            st.screencopy_tick();
            if st.screencopy.is_empty() {
                st.screencopy_timer = false;
                TimeoutAction::Drop
            } else {
                TimeoutAction::ToDuration(Duration::from_millis(33))
            }
        });
    }

    fn screencopy_tick(&mut self) {
        let pending = std::mem::take(&mut self.screencopy);
        // one render per output (and cursor choice) serves every frame this tick
        let mut cache: Vec<(String, bool, Option<image::RgbaImage>)> = vec![];
        for p in pending {
            if !p.frame.is_alive() || !p.buffer.is_alive() {
                continue;
            }
            let Some(Some(info)) = p.frame.data::<Option<FrameInfo>>() else { continue };
            let name = info.output.name();
            // copy_with_damage: wait until the screen changed (but answer within 1 s)
            let last = self.copy_seq.get(&name).copied().unwrap_or(0);
            if p.damage && self.damage_seq <= last && p.since.elapsed() < Duration::from_secs(1) {
                self.screencopy.push(p);
                continue;
            }
            let img = match cache.iter().find(|(n, c, _)| *n == name && *c == info.cursor) {
                Some((_, _, img)) => img.clone(),
                None => {
                    let out = info.output.clone();
                    let cursor = info.cursor;
                    let img = self.with_renderer(|st, r| crate::render::grab_with(st, r, &out, cursor)).and_then(|r| r.ok());
                    cache.push((name.clone(), cursor, img.clone()));
                    img
                }
            };
            let Some(img) = img else {
                p.frame.failed();
                continue;
            };
            let (x, y, w, h) = (info.x as u32, info.y as u32, info.w as u32, info.h as u32);
            if x + w > img.width() || y + h > img.height() {
                p.frame.failed(); // the mode changed under us
                continue;
            }
            let wrote = with_buffer_contents_mut(&p.buffer, |ptr, len, d| {
                let stride = d.stride as usize;
                let base = d.offset as usize;
                if base + stride * (h as usize - 1) + w as usize * 4 > len {
                    return false;
                }
                let src = img.as_raw();
                let iw = img.width() as usize;
                for row in 0..h as usize {
                    let s = ((y as usize + row) * iw + x as usize) * 4;
                    // SAFETY: bounds checked against the pool length above
                    let dst = unsafe { std::slice::from_raw_parts_mut(ptr.add(base + row * stride), w as usize * 4) };
                    rgba_to_xrgb(&src[s..s + w as usize * 4], dst);
                }
                true
            });
            if !matches!(wrote, Ok(true)) {
                p.frame.failed();
                continue;
            }
            self.copy_seq.insert(name, self.damage_seq);
            p.frame.flags(zwlr_screencopy_frame_v1::Flags::empty());
            if p.damage {
                p.frame.damage(0, 0, w, h);
            }
            let now: Duration = Clock::<Monotonic>::new().now().into();
            let secs = now.as_secs();
            p.frame.ready((secs >> 32) as u32, secs as u32, now.subsec_nanos());
        }
    }
}

/// R,G,B,A bytes → little-endian XRGB8888 (B,G,R,X in memory).
pub fn rgba_to_xrgb(src: &[u8], dst: &mut [u8]) {
    for (s, d) in src.chunks_exact(4).zip(dst.chunks_exact_mut(4)) {
        d[0] = s[2];
        d[1] = s[1];
        d[2] = s[0];
        d[3] = 255;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn regions_and_pixels() {
        assert_eq!(region_px((1920, 1080), 1.0, None), Some((0, 0, 1920, 1080)));
        assert_eq!(region_px((1920, 1080), 1.5, Some((10, 10, 100, 50))), Some((15, 15, 150, 75)));
        assert_eq!(region_px((1920, 1080), 1.0, Some((5000, 0, 10, 10))), None);
        let mut d = [0u8; 4];
        rgba_to_xrgb(&[1, 2, 3, 4], &mut d);
        assert_eq!(d, [3, 2, 1, 255]);
    }
}
