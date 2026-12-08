//! cry-shot — screenshots, colour picker and screen recording for crywm.
//!
//!   cry-shot                         same as the Print key: open the overlay
//!                                    (or stop a running recording)
//!   cry-shot --full                  the whole monitor
//!   cry-shot --region X,Y,W,H        a part of it (monitor pixels)
//!   cry-shot --window                the focused window
//!   cry-shot --pick X,Y              print the colour at a pixel
//!   cry-shot --record SECS           record (with --region for a part)
//!   cry-shot --stop                  stop a recording
//!
//!   options: --copy (to the clipboard)  --no-save  -o FILE  --output MONITOR
//!
//! In the overlay: drag to pick an area, then Enter = save + copy,
//! Ctrl+C = copy only, Ctrl+S = save only. R / W / S / C / V switch between
//! area, window, screen, colour and video. Print again stops a recording.

mod marks;
mod overlay;

use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use cry_common::ipc::{Client, Event, OutputInfo, Request, State};

pub fn runtime_dir() -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir)
}

pub fn shots_dir() -> PathBuf {
    cry_common::sys::user_dir("PICTURES", "Pictures").join("Screenshots")
}

pub fn videos_dir() -> PathBuf {
    cry_common::sys::user_dir("VIDEOS", "Videos").join("Recordings")
}

/// "Screenshot 2026-12-08 13-45-02.png", never overwriting.
pub fn stamped(dir: &Path, what: &str, ext: &str) -> PathBuf {
    let out = std::process::Command::new("date").arg("+%Y-%m-%d %H-%M-%S").output().ok();
    let stamp = out.and_then(|o| String::from_utf8(o.stdout).ok()).map(|s| s.trim().to_string()).unwrap_or_default();
    let mut p = dir.join(format!("{what} {stamp}.{ext}"));
    let mut n = 2;
    while p.exists() {
        p = dir.join(format!("{what} {stamp} ({n}).{ext}"));
        n += 1;
    }
    p
}

fn call(req: &Request) -> Result<(), String> {
    match Client::call(req) {
        Ok(Event::Error { message }) => Err(message),
        Ok(_) => Ok(()),
        Err(e) => Err(format!("can't reach crywm: {e}")),
    }
}

/// Ask crywm for a frame of a monitor and load it.
pub fn capture(output: &str) -> Result<image::RgbaImage, String> {
    let path = runtime_dir().join(format!("cry-shot-{}.png", std::process::id()));
    let _ = std::fs::remove_file(&path);
    call(&Request::Capture { path: path.to_string_lossy().into(), output: output.into() })?;
    let t = Instant::now();
    while !path.exists() {
        if t.elapsed() > Duration::from_secs(5) {
            return Err("crywm didn't send a frame".into());
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    let img = image::open(&path).map_err(|e| e.to_string())?.to_rgba8();
    let _ = std::fs::remove_file(&path);
    Ok(img)
}

pub fn monitor(output: &str) -> Option<OutputInfo> {
    let Ok(Event::Outputs { outputs }) = Client::call(&Request::Outputs) else { return None };
    let st = state();
    // "" = the focused monitor: the one the focused workspace is on
    let want = if output.is_empty() {
        st.as_ref().and_then(|s| s.workspaces.iter().find(|w| w.focused).map(|w| w.output.clone())).unwrap_or_default()
    } else {
        output.to_string()
    };
    outputs.iter().find(|o| o.name == want).or_else(|| outputs.iter().find(|o| o.enabled)).cloned()
}

pub fn state() -> Option<State> {
    match Client::call(&Request::Get) {
        Ok(Event::State(s)) => Some(s),
        _ => None,
    }
}

/// What to do with a finished picture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Deliver {
    pub save: bool,
    pub copy: bool,
}

/// Save and/or copy a picture; returns the saved file.
pub fn deliver(img: &image::RgbaImage, how: Deliver, out: Option<PathBuf>) -> Result<Option<PathBuf>, String> {
    let mut saved = None;
    let file = if how.save {
        let p = out.unwrap_or_else(|| stamped(&shots_dir(), "Screenshot", "png"));
        if let Some(d) = p.parent() {
            std::fs::create_dir_all(d).map_err(|e| format!("{}: {e}", d.display()))?;
        }
        img.save_with_format(&p, image::ImageFormat::Png).map_err(|e| e.to_string())?;
        saved = Some(p.clone());
        p
    } else {
        let p = runtime_dir().join(format!("cry-shot-clip-{}.png", std::process::id()));
        img.save_with_format(&p, image::ImageFormat::Png).map_err(|e| e.to_string())?;
        p
    };
    if how.copy {
        // crywm reads the bytes now and keeps them, so the temp file can go
        let r = call(&Request::Clipboard { mime: "image/png".into(), path: file.to_string_lossy().into(), text: String::new() });
        if !how.save {
            let _ = std::fs::remove_file(&file);
        }
        r?;
    }
    Ok(saved)
}

pub fn copy_text(text: &str) -> Result<(), String> {
    call(&Request::Clipboard { mime: "text/plain;charset=utf-8".into(), path: String::new(), text: text.into() })
}

pub fn record(output: &str, region: Option<[i32; 4]>, out: Option<PathBuf>) -> Result<PathBuf, String> {
    let path = out.unwrap_or_else(|| stamped(&videos_dir(), "Recording", "mp4"));
    call(&Request::Record { path: path.to_string_lossy().into(), output: output.into(), region, fps: 30 })?;
    Ok(path)
}

pub fn hex(p: [u8; 4]) -> String {
    format!("#{:02x}{:02x}{:02x}", p[0], p[1], p[2])
}

// ───────────── notifications ─────────────

const IFACE: &str = "org.freedesktop.Notifications";
const PATH: &str = "/org/freedesktop/Notifications";

/// Show a notification; clicking it opens `open` (a file or folder).
/// Waits a little for the click when `wait` is set.
pub fn notify(summary: &str, body: &str, image: Option<&Path>, open: Option<&Path>, wait: bool) {
    use std::collections::HashMap;
    use zbus::zvariant::Value;
    let Ok(conn) = zbus::blocking::Connection::session() else { return };
    let mut hints: HashMap<&str, Value> = HashMap::new();
    let img = image.map(|p| p.to_string_lossy().to_string()).unwrap_or_default();
    if !img.is_empty() {
        hints.insert("image-path", Value::from(img.as_str()));
    }
    let mut actions: Vec<&str> = vec![];
    if open.is_some() {
        actions = vec!["default", "Open", "folder", "Show in folder"];
    }
    let icon = if img.is_empty() { "camera-photo" } else { img.as_str() };
    let Ok(reply) = conn.call_method(Some(IFACE), PATH, Some(IFACE), "Notify", &("cry-shot", 0u32, icon, summary, body, actions, hints, 6000i32)) else { return };
    let Ok(id) = reply.body().deserialize::<u32>() else { return };
    let (Some(open), true) = (open, wait) else { return };
    let open = open.to_path_buf();
    let Ok(proxy) = zbus::blocking::Proxy::new(&conn, IFACE, PATH, IFACE) else { return };
    let Ok(signals) = proxy.receive_signal("ActionInvoked") else { return };
    std::thread::spawn(move || {
        for m in signals {
            if let Ok((nid, key)) = m.body().deserialize::<(u32, String)>() {
                if nid == id {
                    let target = if key == "folder" { open.parent().map(Path::to_path_buf).unwrap_or(open.clone()) } else { open.clone() };
                    let _ = std::process::Command::new("xdg-open").arg(target).spawn();
                    std::process::exit(0);
                }
            }
        }
    });
    std::thread::sleep(Duration::from_secs(8));
}

// ───────────── command line ─────────────

pub fn parse_rect_pub(s: &str) -> Option<[i32; 4]> {
    parse_rect(s)
}

fn parse_rect(s: &str) -> Option<[i32; 4]> {
    let v: Vec<i32> = s.split([',', ' ', 'x']).filter(|p| !p.is_empty()).filter_map(|p| p.trim().parse().ok()).collect();
    (v.len() == 4 && v[2] > 0 && v[3] > 0).then(|| [v[0], v[1], v[2], v[3]])
}

fn crop(img: &image::RgbaImage, r: [i32; 4]) -> image::RgbaImage {
    let x = r[0].clamp(0, img.width() as i32 - 1) as u32;
    let y = r[1].clamp(0, img.height() as i32 - 1) as u32;
    let w = (r[2] as u32).min(img.width() - x).max(1);
    let h = (r[3] as u32).min(img.height() - y).max(1);
    image::imageops::crop_imm(img, x, y, w, h).to_image()
}

/// The focused window's rectangle in the monitor's pixels.
pub fn window_rects(output: &OutputInfo, img_w: u32) -> Vec<(u64, [i32; 4], bool)> {
    let Some(st) = state() else { return vec![] };
    let logical_w = output.current.map(|m| m.w as f64 / if output.scale > 0.0 { output.scale } else { 1.0 }).unwrap_or(img_w as f64);
    let k = img_w as f64 / logical_w.max(1.0);
    st.windows
        .iter()
        .filter(|w| w.visible && w.output == output.name && w.rect[2] > 0)
        .map(|w| {
            let r = w.rect;
            let x = ((r[0] - output.position[0]) as f64 * k).round() as i32;
            let y = ((r[1] - output.position[1]) as f64 * k).round() as i32;
            (w.id, [x, y, (r[2] as f64 * k).round() as i32, (r[3] as f64 * k).round() as i32], w.focused)
        })
        .collect()
}

fn usage() -> ! {
    eprintln!("{}", include_str!("main.rs").lines().take_while(|l| l.starts_with("//!")).map(|l| l.trim_start_matches("//!").strip_prefix(' ').unwrap_or("")).collect::<Vec<_>>().join("\n"));
    std::process::exit(2)
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut output = String::new();
    let mut out: Option<PathBuf> = None;
    let mut how = Deliver { save: true, copy: false };
    let mut cmd: Option<(String, String)> = None;
    let mut overlay_file: Option<PathBuf> = None;
    let mut region: Option<[i32; 4]> = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "-h" | "--help" => usage(),
            "--output" => output = it.next().cloned().unwrap_or_default(),
            "-o" => out = it.next().map(PathBuf::from),
            "--copy" => how.copy = true,
            "--no-save" => how.save = false,
            "--overlay" => overlay_file = it.next().map(PathBuf::from),
            "--region" => region = it.next().and_then(|s| parse_rect(s)).or_else(|| usage()),
            "--full" | "--window" | "--stop" => cmd = Some((a.clone(), String::new())),
            "--pick" | "--record" | "--saved" | "--failed" => cmd = Some((a.clone(), it.next().cloned().unwrap_or_default())),
            _ => usage(),
        }
    }
    if let Some(f) = overlay_file {
        if let Err(e) = overlay::run(&f, &output) {
            eprintln!("cry-shot: {e}");
            std::process::exit(1);
        }
        return;
    }
    if cmd.is_none() && region.is_some() {
        cmd = Some(("--region".into(), String::new()));
    }
    let res: Result<(), String> = (|| {
        match cmd {
            None => {
                // like the Print key
                call(&Request::Action { action: "screenshot".into() })
            }
            Some((c, arg)) => match c.as_str() {
                "--full" | "--region" | "--window" => {
                    let img = capture(&output)?;
                    let img = match c.as_str() {
                        "--region" => crop(&img, region.unwrap()),
                        "--window" => {
                            let mon = monitor(&output).ok_or("no monitor")?;
                            let rects = window_rects(&mon, img.width());
                            let r = rects.iter().find(|r| r.2).or(rects.first()).ok_or("no window on this monitor")?;
                            crop(&img, r.1)
                        }
                        _ => img,
                    };
                    if !how.save && !how.copy {
                        return Err("--no-save without --copy does nothing".into());
                    }
                    if let Some(p) = deliver(&img, how, out)? {
                        println!("{}", p.display());
                    }
                    Ok(())
                }
                "--pick" => {
                    let [x, y] = {
                        let v: Vec<i32> = arg.split(',').filter_map(|p| p.trim().parse().ok()).collect();
                        if v.len() != 2 {
                            usage()
                        }
                        [v[0], v[1]]
                    };
                    let img = capture(&output)?;
                    if x < 0 || y < 0 || x as u32 >= img.width() || y as u32 >= img.height() {
                        return Err("that pixel is off the screen".into());
                    }
                    let h = hex(img.get_pixel(x as u32, y as u32).0);
                    println!("{h}");
                    if how.copy {
                        copy_text(&h)?;
                    }
                    Ok(())
                }
                "--record" => {
                    let secs: f64 = arg.parse().map_err(|_| "--record wants seconds".to_string())?;
                    let p = record(&output, region, out)?;
                    std::thread::sleep(Duration::from_secs_f64(secs));
                    call(&Request::RecordStop)?;
                    println!("{}", p.display());
                    Ok(())
                }
                "--stop" => call(&Request::RecordStop),
                "--saved" => {
                    let p = PathBuf::from(&arg);
                    let name = p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                    notify("Recording saved", &name, None, Some(&p), true);
                    Ok(())
                }
                "--failed" => {
                    notify("Recording failed", "ffmpeg couldn't finish the video (is libx264 installed?)", None, None, false);
                    Ok(())
                }
                _ => usage(),
            },
        }
    })();
    if let Err(e) = res {
        eprintln!("cry-shot: {e}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rects() {
        assert_eq!(parse_rect("10,20,300,400"), Some([10, 20, 300, 400]));
        assert_eq!(parse_rect("10 20 300x400"), Some([10, 20, 300, 400]));
        assert_eq!(parse_rect("1,2,3"), None);
        assert_eq!(hex([255, 0, 16, 255]), "#ff0010");
        let img = image::RgbaImage::new(10, 10);
        assert_eq!(crop(&img, [8, 8, 50, 50]).dimensions(), (2, 2));
    }
}
