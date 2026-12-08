//! Screenshots, screen recording and the clipboard crywm itself owns.
//!
//! Print freezes the focused monitor into a PNG and starts `cry-shot` over it,
//! so the overlay never ends up in the picture. Recording renders the monitor
//! offscreen on a timer and pipes raw frames to ffmpeg from another thread.

use std::{
    io::Write,
    os::fd::OwnedFd,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{mpsc, Arc},
    time::{Duration, Instant},
};

use smithay::{
    backend::renderer::gles::GlesRenderer,
    output::Output,
    reexports::calloop::{
        timer::{TimeoutAction, Timer},
        RegistrationToken,
    },
    wayland::selection::{
        data_device::set_data_device_selection,
        primary_selection::set_primary_selection,
        SelectionTarget,
    },
};

use crate::state::{Backend, CryState};

pub struct CaptureReq {
    pub path: PathBuf,
    /// monitor name; "" = the focused one
    pub output: String,
    /// run this once the file is written
    pub then: Option<String>,
}

/// What a server-side selection holds.
#[derive(Clone, Debug)]
pub enum Clip {
    /// bytes crywm hands out itself (screenshots, picked colours)
    Data(Arc<ClipData>),
    /// an X11 app owns it; XWayland transfers it
    X11,
}

#[derive(Debug)]
pub struct ClipData {
    pub mimes: Vec<String>,
    pub bytes: Vec<u8>,
}

pub const TEXT_MIMES: [&str; 5] = ["text/plain;charset=utf-8", "text/plain", "UTF8_STRING", "TEXT", "STRING"];

pub fn clip_from(mime: &str, path: &str, text: String) -> Result<Clip, String> {
    let (mimes, bytes) = if !path.is_empty() {
        let bytes = std::fs::read(path).map_err(|e| format!("{path}: {e}"))?;
        (vec![mime.to_string()], bytes)
    } else if mime.is_empty() || TEXT_MIMES.contains(&mime) {
        (TEXT_MIMES.iter().map(|s| s.to_string()).collect(), text.into_bytes())
    } else if mime.starts_with("text/") {
        // text/uri-list (copied files), text/html…: its own type first so apps
        // know what it is, plain text after for everything else
        let mut m = vec![mime.to_string()];
        m.extend(TEXT_MIMES.iter().map(|s| s.to_string()));
        (m, text.into_bytes())
    } else {
        (vec![mime.to_string()], text.into_bytes())
    };
    Ok(Clip::Data(Arc::new(ClipData { mimes, bytes })))
}

/// Write clipboard bytes to a client without blocking the compositor.
pub fn write_to_fd(fd: OwnedFd, bytes: Arc<ClipData>) {
    std::thread::spawn(move || {
        let mut f = std::fs::File::from(fd);
        let _ = f.write_all(&bytes.bytes);
    });
}

pub struct Recording {
    pub output: String,
    pub path: PathBuf,
    /// x, y, w, h in the monitor's pixels (even sizes)
    region: [i32; 4],
    tx: Option<mpsc::SyncSender<Vec<u8>>>,
    timer: RegistrationToken,
    pub started: Instant,
    pub dropped: u64,
}

/// Unique file name like "Screenshot 2026-12-08 13-45-02.png".
pub fn stamped(dir: &Path, what: &str, ext: &str) -> PathBuf {
    let out = Command::new("date").arg("+%Y-%m-%d %H-%M-%S").output().ok();
    let stamp = out
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| format!("{}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)));
    let mut p = dir.join(format!("{what} {stamp}.{ext}"));
    let mut n = 2;
    while p.exists() {
        p = dir.join(format!("{what} {stamp} ({n}).{ext}"));
        n += 1;
    }
    p
}

pub fn shots_dir() -> PathBuf {
    cry_common::sys::user_dir("PICTURES", "Pictures").join("Screenshots")
}

fn save_png(img: &image::RgbaImage, path: &Path) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    // write next to it, then rename: readers never see half a file
    let tmp = path.with_file_name(format!(".{}.part", path.file_name().unwrap_or_default().to_string_lossy()));
    img.save_with_format(&tmp, image::ImageFormat::Png).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, path).map_err(|e| e.to_string())
}

impl CryState {
    /// Run `f` with the GL renderer, whatever the backend.
    pub fn with_renderer<R>(&mut self, f: impl FnOnce(&mut CryState, &mut GlesRenderer) -> R) -> Option<R> {
        let mut b = std::mem::replace(&mut self.backend, Backend::None);
        let out = match &mut b {
            Backend::Winit(w) => Some(f(self, w.backend.renderer())),
            Backend::Udev(u) if smithay::backend::session::Session::is_active(&u.session) => Some(f(self, &mut u.renderer)),
            Backend::Headless(h) => Some(f(self, &mut h.renderer)),
            _ => None,
        };
        self.backend = b;
        out
    }

    pub fn output_named(&self, name: &str) -> Option<Output> {
        if name.is_empty() {
            return self.outputs.get(self.active_output).map(|(o, _)| o.clone());
        }
        self.outputs.iter().find(|(o, _)| o.name() == name).map(|(o, _)| o.clone())
    }

    pub fn grab(&mut self, output: &Output) -> Result<image::RgbaImage, String> {
        self.with_renderer(|st, r| crate::render::grab(st, r, output)).unwrap_or_else(|| Err("the screen is not available".into()))
    }

    /// Queue a capture; it runs as soon as the event loop is idle.
    pub fn queue_capture(&mut self, req: CaptureReq) {
        self.captures.push(req);
        self.lh.insert_idle(|st| st.run_captures());
    }

    pub fn run_captures(&mut self) {
        for req in std::mem::take(&mut self.captures) {
            let Some(output) = self.output_named(&req.output) else {
                tracing::warn!("capture: no monitor {:?}", req.output);
                continue;
            };
            match self.grab(&output).and_then(|img| save_png(&img, &req.path)) {
                Ok(()) => {
                    tracing::info!("screenshot saved to {}", req.path.display());
                    if let Some(cmd) = req.then {
                        self.spawn(&cmd);
                    }
                }
                Err(e) => tracing::error!("screenshot failed: {e}"),
            }
        }
    }

    /// The Print key: stop a recording, or freeze the screen and open cry-shot.
    pub fn print_key(&mut self) {
        if self.recording.is_some() {
            self.stop_recording();
            return;
        }
        // already open: cry-shot handles the key itself
        let open = self.outputs.iter().any(|(o, _)| smithay::desktop::layer_map_for_output(o).layers().any(|l| l.namespace() == "cry-shot"));
        if open || self.shot_started.is_some_and(|t| t.elapsed() < Duration::from_millis(1500)) {
            return;
        }
        let Some(output) = self.output_named("") else { return };
        if !crate::components::available("shot") {
            tracing::warn!("cry-shot isn't installed: saving the whole screen instead");
            self.screenshot_now();
            return;
        }
        self.shot_started = Some(Instant::now());
        let dir = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let path = dir.join(format!("crywm-freeze-{}.png", output.name()));
        // next to crywm (a build tree) or on PATH
        let shot = crate::components::bin("shot");
        let cmd = format!("{} --overlay {} --output {}", sh_quote(&shot.to_string_lossy()), sh_quote(&path.to_string_lossy()), sh_quote(&output.name()));
        self.queue_capture(CaptureReq { path, output: output.name(), then: Some(cmd) });
    }

    /// The whole focused monitor straight to ~/Pictures/Screenshots.
    pub fn screenshot_now(&mut self) {
        let path = stamped(&shots_dir(), "Screenshot", "png");
        // say so: a silent save looks like nothing happened
        let then = if crate::components::available("shot") {
            Some(format!("{} --saved {}", sh_quote(&crate::components::bin("shot").to_string_lossy()), sh_quote(&path.to_string_lossy())))
        } else if crate::components::available("notify") {
            Some(format!("{} send 'Screenshot saved' {}", sh_quote(&crate::components::bin("notify").to_string_lossy()), sh_quote(&path.to_string_lossy())))
        } else {
            None
        };
        self.queue_capture(CaptureReq { path, output: String::new(), then });
    }

    pub fn set_clipboard(&mut self, c: Clip) {
        let Clip::Data(d) = &c else { return };
        let mimes = d.mimes.clone();
        set_data_device_selection(&self.dh, &self.seat, mimes.clone(), c.clone());
        if let Some(xwm) = self.xwm.as_mut() {
            crate::xwayland::offer_selection(xwm, SelectionTarget::Clipboard, Some(mimes));
        }
    }

    #[allow(dead_code)]
    pub fn set_primary(&mut self, c: Clip) {
        let Clip::Data(d) = &c else { return };
        set_primary_selection(&self.dh, &self.seat, d.mimes.clone(), c.clone());
    }

    pub fn start_recording(&mut self, path: PathBuf, output: &str, region: Option<[i32; 4]>, fps: u32) -> Result<(), String> {
        if self.recording.is_some() {
            return Err("already recording".into());
        }
        let out = self.output_named(output).ok_or("no such monitor")?;
        let mode = out.current_mode().ok_or("monitor has no mode")?;
        let (ow, oh) = (mode.size.w, mode.size.h);
        let [mut x, mut y, mut w, mut h] = region.unwrap_or([0, 0, ow, oh]);
        x = x.clamp(0, ow - 2);
        y = y.clamp(0, oh - 2);
        w = w.min(ow - x).max(2) & !1; // the encoder wants even sizes
        h = h.min(oh - y).max(2) & !1;
        let fps = if fps == 0 { 30 } else { fps.clamp(5, 60) };
        if let Some(d) = path.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        let mut child = Command::new("ffmpeg")
            .args(["-hide_banner", "-loglevel", "error", "-y", "-f", "rawvideo", "-pix_fmt", "rgba", "-video_size"])
            .arg(format!("{w}x{h}"))
            .args(["-use_wallclock_as_timestamps", "1", "-i", "-"])
            .args(["-c:v", "libx264", "-preset", "veryfast", "-crf", "22", "-pix_fmt", "yuv420p", "-fps_mode", "vfr", "-movflags", "+faststart"])
            .arg(&path)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .map_err(|e| format!("ffmpeg: {e}"))?;
        let mut stdin = child.stdin.take().ok_or("ffmpeg has no stdin")?;
        // a few frames of slack; when the encoder falls behind, frames are dropped
        let (tx, rx) = mpsc::sync_channel::<Vec<u8>>(4);
        let done = path.clone();
        std::thread::spawn(move || {
            for frame in rx {
                if stdin.write_all(&frame).is_err() {
                    break;
                }
            }
            drop(stdin);
            let ok = child.wait().map(|s| s.success()).unwrap_or(false);
            tracing::info!("recording finished ({}): {}", if ok { "ok" } else { "failed" }, done.display());
            if crate::components::available("shot") {
                let _ = Command::new(crate::components::bin("shot")).arg(if ok { "--saved" } else { "--failed" }).arg(&done).spawn();
            }
        });
        let every = Duration::from_micros(1_000_000 / fps as u64);
        let timer = self
            .lh
            .insert_source(Timer::from_duration(every), move |_, _, st| {
                if st.recording.is_none() {
                    return TimeoutAction::Drop;
                }
                st.record_tick();
                TimeoutAction::ToDuration(every)
            })
            .map_err(|e| e.to_string())?;
        tracing::info!("recording {}x{} at {fps} fps to {}", w, h, path.display());
        self.recording = Some(Recording { output: out.name(), path, region: [x, y, w, h], tx: Some(tx), timer, started: Instant::now(), dropped: 0 });
        self.request_redraw();
        Ok(())
    }

    fn record_tick(&mut self) {
        let Some(name) = self.recording.as_ref().map(|r| r.output.clone()) else { return };
        let Some(out) = self.output_named(&name) else {
            self.stop_recording();
            return;
        };
        let img = match self.grab(&out) {
            Ok(i) => i,
            Err(e) => {
                tracing::debug!("record frame: {e}");
                return;
            }
        };
        let Some(rec) = self.recording.as_mut() else { return };
        let [x, y, w, h] = rec.region;
        let frame = if (x, y, w as u32, h as u32) == (0, 0, img.width(), img.height()) {
            img.into_raw()
        } else {
            crop(&img, x as u32, y as u32, w as u32, h as u32)
        };
        if let Some(tx) = &rec.tx {
            match tx.try_send(frame) {
                Ok(()) => {}
                Err(mpsc::TrySendError::Full(_)) => rec.dropped += 1,
                Err(mpsc::TrySendError::Disconnected(_)) => {
                    tracing::warn!("ffmpeg went away");
                    self.stop_recording();
                }
            }
        }
    }

    pub fn stop_recording(&mut self) {
        if let Some(mut r) = self.recording.take() {
            self.lh.remove(r.timer);
            r.tx.take(); // the writer thread finishes the file
            tracing::info!("recording stopped after {:.1}s ({} frames dropped): {}", r.started.elapsed().as_secs_f32(), r.dropped, r.path.display());
            self.request_redraw();
        }
    }
}

/// Cut a rectangle out of an RGBA image (fast row copies).
pub fn crop(img: &image::RgbaImage, x: u32, y: u32, w: u32, h: u32) -> Vec<u8> {
    let stride = img.width() as usize * 4;
    let raw = img.as_raw();
    let mut out = Vec::with_capacity((w * h * 4) as usize);
    for row in y..y + h {
        let start = row as usize * stride + x as usize * 4;
        out.extend_from_slice(&raw[start..start + w as usize * 4]);
    }
    out
}

pub fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn crop_rows() {
        let mut img = image::RgbaImage::new(4, 3);
        for (x, y, p) in img.enumerate_pixels_mut() {
            *p = image::Rgba([x as u8, y as u8, 0, 255]);
        }
        let c = crop(&img, 1, 1, 2, 2);
        assert_eq!(c, vec![1, 1, 0, 255, 2, 1, 0, 255, 1, 2, 0, 255, 2, 2, 0, 255]);
        assert_eq!(sh_quote("a'b"), "'a'\\''b'");
    }
}

// ───────────── night light ─────────────

/// Minutes past local midnight (asks `date`, so the time zone is always right).
pub fn local_minutes() -> Option<u32> {
    let o = Command::new("date").arg("+%H %M").output().ok()?;
    let s = String::from_utf8_lossy(&o.stdout);
    let mut it = s.split_whitespace().map(|v| v.parse::<u32>().ok());
    Some(it.next()??.min(23) * 60 + it.next()??.min(59))
}

impl CryState {
    /// Apply the night light for the current time (DRM monitors only).
    pub fn update_night(&mut self) {
        let n = self.cfg.night.clone();
        let on = n.enabled && (n.always || local_minutes().is_some_and(|m| n.active_at(m)));
        let gains = if on { cry_common::config::kelvin_rgb(n.temperature.clamp(1900, 6500)) } else { [1.0; 3] };
        if let crate::state::Backend::Udev(u) = &mut self.backend {
            crate::udev::set_gains(u, gains);
        }
        if self.night_on != on {
            tracing::info!("night light {}", if on { "on" } else { "off" });
            self.night_on = on;
        }
    }

    /// Check the schedule once a minute.
    pub fn start_night_timer(&mut self) {
        let _ = self.lh.insert_source(Timer::from_duration(Duration::from_secs(60)), |_, _, st| {
            st.update_night();
            TimeoutAction::ToDuration(Duration::from_secs(60))
        });
    }

    /// Back to neutral colours (quitting).
    pub fn reset_night(&mut self) {
        if let crate::state::Backend::Udev(u) = &mut self.backend {
            crate::udev::set_gains(u, [1.0; 3]);
        }
    }
}

#[cfg(test)]
mod clip_tests {
    #[test]
    fn copied_files_keep_their_type() {
        let super::Clip::Data(d) = super::clip_from("text/uri-list", "", "file:///a\r\n".into()).unwrap() else { panic!() };
        assert_eq!(d.mimes[0], "text/uri-list");
        assert!(d.mimes.iter().any(|m| m == "text/plain"));
        let super::Clip::Data(d) = super::clip_from("", "", "hi".into()).unwrap() else { panic!() };
        assert_eq!(d.mimes[0], "text/plain;charset=utf-8");
    }
}
