//! crywm IPC: a Unix socket speaking one JSON object per line.
//!
//! ```text
//! → {"cmd":"get"}                    ← {"event":"state", ...}
//! → {"cmd":"subscribe"}              ← state now, then every change (+ osd events)
//! → {"cmd":"action","action":"layout cycle"}   any [binds] action
//! → {"cmd":"focus","id":3}  {"cmd":"close","id":3}  {"cmd":"workspace","n":2,"output":"DP-1"}
//! → {"cmd":"osd","kind":"volume","value":0.42,"muted":false}
//! → {"cmd":"outputs"}                ← {"event":"outputs","outputs":[...]}  every connected monitor
//! → {"cmd":"capture","path":"/tmp/a.png","output":""}     save a frame
//! → {"cmd":"clipboard","mime":"image/png","path":"/tmp/a.png"}  (or "text":"#ff0000")
//! → {"cmd":"record","path":"/tmp/a.mp4","region":[0,0,640,480],"fps":30}   {"cmd":"record-stop"}
//! ```
//! Try it: `echo '{"cmd":"get"}' | socat - UNIX-CONNECT:$CRYWM_SOCK`

use serde::{Deserialize, Serialize};
use std::{
    io::{BufRead, BufReader, Write},
    os::unix::net::UnixStream,
    path::PathBuf,
};

pub const ENV: &str = "CRYWM_SOCK";

/// crywm writes the path of the wallpaper it shows here (for the lock screen).
pub fn wallpaper_note() -> PathBuf {
    socket_path().with_extension("wallpaper")
}

pub fn socket_path() -> PathBuf {
    if let Some(p) = std::env::var_os(ENV) {
        return p.into();
    }
    let dir = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    let disp = std::env::var("WAYLAND_DISPLAY").unwrap_or_else(|_| "wayland-0".into());
    dir.join(format!("crywm-{disp}.sock"))
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct WinInfo {
    pub id: u64,
    pub app_id: String,
    pub title: String,
    /// 1-based, on `output`
    pub workspace: usize,
    /// monitor whose workspace it's on
    pub output: String,
    pub focused: bool,
    pub floating: bool,
    pub fullscreen: bool,
    /// x, y, w, h in the global layout (logical pixels); only meaningful when shown
    pub rect: [i32; 4],
    /// on a workspace that is shown right now
    pub visible: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct WsInfo {
    /// 1-based
    pub n: usize,
    pub windows: usize,
    /// shown on its monitor right now
    pub visible: bool,
    /// shown on the focused output
    pub focused: bool,
    pub layout: String,
    /// monitor it belongs to (each monitor has its own 1..9)
    pub output: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct State {
    pub workspaces: Vec<WsInfo>,
    pub windows: Vec<WinInfo>,
    /// layout of the focused workspace
    pub layout: String,
    pub focused: Option<u64>,
    /// a screen recording is running (Print stops it)
    pub recording: bool,
}

impl State {
    pub fn focused_window(&self) -> Option<&WinInfo> {
        self.windows.iter().find(|w| Some(w.id) == self.focused)
    }
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct ModeInfo {
    pub w: i32,
    pub h: i32,
    /// millihertz
    pub refresh: u32,
    pub preferred: bool,
}

impl ModeInfo {
    pub fn hz(&self) -> String {
        let hz = self.refresh as f64 / 1000.0;
        if (hz - hz.round()).abs() < 0.005 {
            format!("{}", hz.round() as i64)
        } else {
            format!("{hz:.2}")
        }
    }
    /// "1920x1080@60" — the format `[[monitors]] mode` uses
    pub fn label(&self) -> String {
        format!("{}x{}@{}", self.w, self.h, self.hz())
    }
    /// Does a "WxH[@Hz]" string pick this mode?
    pub fn matches(&self, w: i32, h: i32, hz: Option<f64>) -> bool {
        self.w == w && self.h == h && hz.is_none_or(|hz| ((hz * 1000.0) - self.refresh as f64).abs() < 30.0)
    }
}

/// Pick the best mode for a config string ("" → preferred).
pub fn pick_mode(modes: &[ModeInfo], want: &str) -> Option<usize> {
    let preferred = modes.iter().position(|m| m.preferred).or(if modes.is_empty() { None } else { Some(0) });
    let Some((w, h, hz)) = crate::config::parse_mode(want) else { return preferred };
    if let Some(i) = modes.iter().position(|m| m.matches(w, h, hz)) {
        return Some(i);
    }
    // same size, closest refresh (or the highest if none was asked for)
    let target = hz.map(|hz| (hz * 1000.0) as i64).unwrap_or(i64::MAX);
    modes
        .iter()
        .enumerate()
        .filter(|(_, m)| m.w == w && m.h == h)
        .min_by_key(|(_, m)| (m.refresh as i64 - target).abs())
        .map(|(i, _)| i)
        .or(preferred)
}

/// A connected monitor.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct OutputInfo {
    /// connector, e.g. "HDMI-A-1"
    pub name: String,
    pub make: String,
    pub model: String,
    /// laptop panel
    pub internal: bool,
    pub width_mm: i32,
    pub height_mm: i32,
    pub modes: Vec<ModeInfo>,
    pub current: Option<ModeInfo>,
    pub position: [i32; 2],
    pub enabled: bool,
    pub primary: bool,
    /// 1-based workspace shown on it (0 = off)
    pub workspace: usize,
    /// output scale (1.0, 1.25, 2.0 ...); 0 = unknown, treat as 1
    pub scale: f64,
}

impl OutputInfo {
    /// "Samsung LS24C33xG" / "Built-in display"
    pub fn title(&self) -> String {
        let s = format!("{} {}", self.make, self.model).trim().to_string();
        if !s.is_empty() && s != "Unknown Unknown" {
            s
        } else if self.internal {
            "Built-in display".into()
        } else {
            self.name.clone()
        }
    }
    /// diagonal in inches, if the monitor reports its size
    pub fn inches(&self) -> Option<f64> {
        (self.width_mm > 0 && self.height_mm > 0).then(|| ((self.width_mm.pow(2) + self.height_mm.pow(2)) as f64).sqrt() / 25.4)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "event", rename_all = "kebab-case")]
pub enum Event {
    Outputs { outputs: Vec<OutputInfo> },
    State(State),
    /// volume / brightness changed: shown by cry-osd
    Osd { kind: String, value: f32, muted: bool },
    /// the config file was reloaded
    Reload,
    Ok,
    Error { message: String },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "cmd", rename_all = "kebab-case")]
pub enum Request {
    Get,
    Subscribe,
    Action { action: String },
    Focus { id: u64 },
    Close { id: u64 },
    Workspace {
        n: usize,
        /// monitor to switch on ("" = the focused one)
        #[serde(default)]
        output: String,
    },
    Osd { kind: String, value: f32, muted: bool },
    Outputs,
    /// Save the next frame of a monitor ("" = the focused one) as a PNG at `path`.
    /// The file appears atomically once it is written.
    Capture {
        path: String,
        #[serde(default)]
        output: String,
    },
    /// crywm owns the clipboard from now on (it outlives the sender):
    /// either the bytes of the file at `path`, or `text`.
    Clipboard {
        mime: String,
        #[serde(default)]
        path: String,
        #[serde(default)]
        text: String,
    },
    /// Record a monitor (or a part of it, x y w h in its own pixels) to an mp4.
    Record {
        path: String,
        #[serde(default)]
        output: String,
        #[serde(default)]
        region: Option<[i32; 4]>,
        #[serde(default)]
        fps: u32,
    },
    RecordStop,
}

pub struct Client {
    stream: BufReader<UnixStream>,
}

impl Client {
    pub fn connect() -> std::io::Result<Client> {
        let s = UnixStream::connect(socket_path())?;
        Ok(Client { stream: BufReader::new(s) })
    }

    pub fn send(&mut self, req: &Request) -> std::io::Result<()> {
        let mut line = serde_json::to_string(req).map_err(std::io::Error::other)?;
        line.push('\n');
        self.stream.get_mut().write_all(line.as_bytes())
    }

    pub fn recv(&mut self) -> std::io::Result<Event> {
        let mut line = String::new();
        if self.stream.read_line(&mut line)? == 0 {
            return Err(std::io::ErrorKind::UnexpectedEof.into());
        }
        serde_json::from_str(&line).map_err(std::io::Error::other)
    }

    /// One request, one reply.
    pub fn call(req: &Request) -> std::io::Result<Event> {
        let mut c = Client::connect()?;
        c.send(req)?;
        c.recv()
    }

    /// Run a [binds] action in crywm (fire and forget).
    pub fn action(action: &str) {
        let _ = Client::call(&Request::Action { action: action.into() });
    }

    /// Stream events on a background thread, reconnecting if crywm restarts.
    pub fn subscribe(mut on_event: impl FnMut(Event) + Send + 'static) {
        std::thread::spawn(move || loop {
            if let Ok(mut c) = Client::connect() {
                if c.send(&Request::Subscribe).is_ok() {
                    while let Ok(ev) = c.recv() {
                        on_event(ev);
                    }
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(500));
        });
    }
}
