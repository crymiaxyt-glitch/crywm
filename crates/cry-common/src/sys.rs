//! System readings and controls shared by cry-bar and cry-osd:
//! CPU, memory, temperature, battery, network, volume, brightness.
//! Everything degrades gracefully when a tool or file isn't there.

use std::{path::PathBuf, process::Command};

fn read(p: impl AsRef<std::path::Path>) -> Option<String> {
    std::fs::read_to_string(p).ok().map(|s| s.trim().to_string())
}

/// Run a tool, giving up after 1.5s (wpctl can hang when PipeWire is down).
fn run(cmd: &str, args: &[&str]) -> Option<String> {
    use std::io::Read;
    let mut child = Command::new(cmd)
        .args(args)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .stdin(std::process::Stdio::null())
        .spawn()
        .ok()?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(1500);
    loop {
        match child.try_wait() {
            Ok(Some(st)) => {
                let mut out = String::new();
                child.stdout.take()?.read_to_string(&mut out).ok()?;
                return st.success().then_some(out);
            }
            Ok(None) if std::time::Instant::now() < deadline => std::thread::sleep(std::time::Duration::from_millis(10)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
}

// ───────── cpu / memory / temperature ─────────

/// Feed successive samples; returns busy fraction since the previous sample.
#[derive(Default)]
pub struct CpuMeter {
    last: Option<(u64, u64)>,
}

impl CpuMeter {
    pub fn sample(&mut self) -> f32 {
        let Some(line) = read("/proc/stat").and_then(|s| s.lines().next().map(String::from)) else { return 0.0 };
        let v: Vec<u64> = line.split_whitespace().skip(1).filter_map(|x| x.parse().ok()).collect();
        if v.len() < 4 {
            return 0.0;
        }
        let idle = v[3] + v.get(4).copied().unwrap_or(0);
        let total: u64 = v.iter().take(8).sum();
        let r = match self.last {
            Some((pt, pi)) if total > pt => 1.0 - (idle - pi.min(idle)) as f32 / (total - pt) as f32,
            _ => 0.0,
        };
        self.last = Some((total, idle));
        r.clamp(0.0, 1.0)
    }
}

/// (used fraction, used GiB, total GiB)
pub fn memory() -> (f32, f32, f32) {
    let Some(m) = read("/proc/meminfo") else { return (0.0, 0.0, 0.0) };
    let get = |k: &str| -> f32 {
        m.lines()
            .find(|l| l.starts_with(k))
            .and_then(|l| l.split_whitespace().nth(1))
            .and_then(|v| v.parse::<f32>().ok())
            .unwrap_or(0.0)
    };
    let total = get("MemTotal:");
    let avail = get("MemAvailable:");
    if total <= 0.0 {
        return (0.0, 0.0, 0.0);
    }
    let used = total - avail;
    (used / total, used / 1048576.0, total / 1048576.0)
}

/// CPU temperature in °C (k10temp / zenpower / coretemp, else ACPI).
pub fn temperature() -> Option<f32> {
    let mut best: Option<(u8, f32)> = None;
    for e in std::fs::read_dir("/sys/class/hwmon").ok()?.flatten() {
        let p = e.path();
        let name = read(p.join("name")).unwrap_or_default();
        let rank = match name.as_str() {
            "k10temp" | "zenpower" | "coretemp" | "cpu_thermal" => 0,
            "acpitz" => 1,
            _ => continue,
        };
        if let Some(t) = read(p.join("temp1_input")).and_then(|v| v.parse::<f32>().ok()) {
            if best.is_none_or(|(r, _)| rank < r) {
                best = Some((rank, t / 1000.0));
            }
        }
    }
    best.map(|b| b.1)
}

// ───────── battery ─────────

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Battery {
    pub level: f32,
    pub charging: bool,
    pub full: bool,
}

pub fn battery() -> Option<Battery> {
    for e in std::fs::read_dir("/sys/class/power_supply").ok()?.flatten() {
        let p = e.path();
        if read(p.join("type")).as_deref() != Some("Battery") {
            continue;
        }
        let level = read(p.join("capacity")).and_then(|v| v.parse::<f32>().ok())? / 100.0;
        let status = read(p.join("status")).unwrap_or_default();
        let ac = std::fs::read_dir("/sys/class/power_supply")
            .ok()?
            .flatten()
            .any(|e| read(e.path().join("type")).as_deref() == Some("Mains") && read(e.path().join("online")).as_deref() == Some("1"));
        return Some(Battery { level, charging: status == "Charging" || (ac && status != "Discharging"), full: status == "Full" });
    }
    None
}

// ───────── network ─────────

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Net {
    /// "wifi", "ethernet" or "" (offline)
    pub kind: String,
    pub name: String,
    /// wifi signal 0..1
    pub signal: f32,
}

pub fn network() -> Net {
    if let Some(out) = run("nmcli", &["-t", "-f", "TYPE,STATE,CONNECTION", "dev"]) {
        for l in out.lines() {
            let f: Vec<&str> = l.splitn(3, ':').collect();
            if f.len() == 3 && f[1] == "connected" && (f[0] == "wifi" || f[0] == "ethernet") {
                let mut n = Net { kind: f[0].into(), name: f[2].into(), signal: 1.0 };
                if f[0] == "wifi" {
                    if let Some(w) = run("nmcli", &["-t", "-f", "ACTIVE,SIGNAL", "dev", "wifi"]) {
                        n.signal = w
                            .lines()
                            .find(|l| l.starts_with("yes:"))
                            .and_then(|l| l[4..].parse::<f32>().ok())
                            .map(|s| s / 100.0)
                            .unwrap_or(1.0);
                    }
                }
                return n;
            }
        }
        return Net::default();
    }
    // no NetworkManager: look at interfaces
    let Ok(rd) = std::fs::read_dir("/sys/class/net") else { return Net::default() };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if name == "lo" || read(e.path().join("operstate")).as_deref() != Some("up") {
            continue;
        }
        let wifi = e.path().join("wireless").exists() || e.path().join("phy80211").exists();
        return Net { kind: if wifi { "wifi" } else { "ethernet" }.into(), name, signal: 1.0 };
    }
    Net::default()
}

// ───────── volume ─────────

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Volume {
    pub level: f32,
    pub muted: bool,
}

pub fn volume() -> Option<Volume> {
    if let Some(o) = run("wpctl", &["get-volume", "@DEFAULT_AUDIO_SINK@"]) {
        // "Volume: 0.40 [MUTED]"
        let level = o.split_whitespace().nth(1).and_then(|v| v.parse().ok())?;
        return Some(Volume { level, muted: o.contains("MUTED") });
    }
    if let Some(o) = run("pactl", &["get-sink-volume", "@DEFAULT_SINK@"]) {
        let level = o.split('/').nth(1).and_then(|v| v.trim().trim_end_matches('%').parse::<f32>().ok())? / 100.0;
        let muted = run("pactl", &["get-sink-mute", "@DEFAULT_SINK@"]).is_some_and(|m| m.contains("yes"));
        return Some(Volume { level, muted });
    }
    if let Some(o) = run("amixer", &["get", "Master"]) {
        let pct = o.split('[').find_map(|p| p.split(']').next()?.strip_suffix('%')?.parse::<f32>().ok())?;
        return Some(Volume { level: pct / 100.0, muted: o.contains("[off]") });
    }
    None
}

/// "+5", "-5", "40" (percent), "mute" (toggle), "mic-mute".
pub fn set_volume(arg: &str, allow_over: bool) {
    let limit = if allow_over { "1.5" } else { "1.0" };
    if crate::which("wpctl") {
        let sink = "@DEFAULT_AUDIO_SINK@";
        match arg {
            "mute" => drop(run("wpctl", &["set-mute", sink, "toggle"])),
            "mic-mute" => drop(run("wpctl", &["set-mute", "@DEFAULT_AUDIO_SOURCE@", "toggle"])),
            a => {
                let v = if let Some(n) = a.strip_prefix('+') {
                    format!("{n}%+")
                } else if let Some(n) = a.strip_prefix('-') {
                    format!("{n}%-")
                } else {
                    format!("{a}%")
                };
                run("wpctl", &["set-volume", "-l", limit, sink, &v]);
                if a.starts_with('+') {
                    run("wpctl", &["set-mute", sink, "0"]);
                }
            }
        }
    } else if crate::which("pactl") {
        match arg {
            "mute" => drop(run("pactl", &["set-sink-mute", "@DEFAULT_SINK@", "toggle"])),
            "mic-mute" => drop(run("pactl", &["set-source-mute", "@DEFAULT_SOURCE@", "toggle"])),
            a => {
                let v = if a.starts_with('+') || a.starts_with('-') { format!("{a}%") } else { format!("{a}%") };
                run("pactl", &["set-sink-volume", "@DEFAULT_SINK@", &v]);
                if !allow_over {
                    if let Some(vol) = volume() {
                        if vol.level > 1.0 {
                            run("pactl", &["set-sink-volume", "@DEFAULT_SINK@", "100%"]);
                        }
                    }
                }
            }
        }
    } else if crate::which("amixer") {
        match arg {
            "mute" => drop(run("amixer", &["-q", "set", "Master", "toggle"])),
            "mic-mute" => drop(run("amixer", &["-q", "set", "Capture", "toggle"])),
            a => {
                let v = if let Some(n) = a.strip_prefix('+') {
                    format!("{n}%+")
                } else if let Some(n) = a.strip_prefix('-') {
                    format!("{n}%-")
                } else {
                    format!("{a}%")
                };
                run("amixer", &["-q", "set", "Master", &v, "unmute"]);
            }
        }
    }
}

// ───────── brightness ─────────

fn backlight() -> Option<PathBuf> {
    let rd = std::fs::read_dir("/sys/class/backlight").ok()?;
    rd.flatten().map(|e| e.path()).max_by_key(|p| read(p.join("max_brightness")).and_then(|v| v.parse::<u64>().ok()).unwrap_or(0))
}

/// 0..1
pub fn brightness() -> Option<f32> {
    let b = backlight()?;
    let cur: f32 = read(b.join("brightness"))?.parse().ok()?;
    let max: f32 = read(b.join("max_brightness"))?.parse().ok()?;
    (max > 0.0).then(|| cur / max)
}

/// "+5", "-5", "40" (percent). Uses brightnessctl, or logind's SetBrightness
/// (works without root on systemd-logind and elogind).
pub fn set_brightness(arg: &str) {
    if crate::which("brightnessctl") {
        let v = if let Some(n) = arg.strip_prefix('+') {
            format!("+{n}%")
        } else if let Some(n) = arg.strip_prefix('-') {
            format!("{n}%-")
        } else {
            format!("{arg}%")
        };
        run("brightnessctl", &["-q", "set", &v]);
        return;
    }
    let Some(b) = backlight() else { return };
    let Some(max) = read(b.join("max_brightness")).and_then(|v| v.parse::<f32>().ok()) else { return };
    let cur = brightness().unwrap_or(0.5) * 100.0;
    let pct = if let Some(n) = arg.strip_prefix('+') {
        cur + n.parse::<f32>().unwrap_or(5.0)
    } else if let Some(n) = arg.strip_prefix('-') {
        cur - n.parse::<f32>().unwrap_or(5.0)
    } else {
        arg.parse().unwrap_or(cur)
    };
    let raw = ((pct.clamp(1.0, 100.0) / 100.0) * max).round() as u32;
    let dev = b.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let _ = Command::new("dbus-send")
        .args([
            "--system",
            "--print-reply",
            "--dest=org.freedesktop.login1",
            "/org/freedesktop/login1/session/auto",
            "org.freedesktop.login1.Session.SetBrightness",
            "string:backlight",
        ])
        .arg(format!("string:{dev}"))
        .arg(format!("uint32:{raw}"))
        .output();
}

/// An XDG user folder ("PICTURES", "VIDEOS", "DOWNLOAD", ...) from
/// ~/.config/user-dirs.dirs, or ~/<fallback>.
pub fn user_dir(key: &str, fallback: &str) -> std::path::PathBuf {
    let home = std::path::PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
    let cfg = std::env::var_os("XDG_CONFIG_HOME").map(std::path::PathBuf::from).unwrap_or_else(|| home.join(".config"));
    let text = std::fs::read_to_string(cfg.join("user-dirs.dirs")).unwrap_or_default();
    let want = format!("XDG_{key}_DIR=");
    for line in text.lines() {
        if let Some(v) = line.trim().strip_prefix(&want) {
            let v = v.trim().trim_matches('"').replace("$HOME", &home.to_string_lossy());
            if !v.is_empty() && v != home.to_string_lossy() {
                return v.into();
            }
        }
    }
    home.join(fallback)
}

/// Is `bin` somewhere on $PATH?
pub fn on_path(bin: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(bin).is_file()))
}
