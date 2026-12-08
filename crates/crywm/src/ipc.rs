//! IPC server: `$XDG_RUNTIME_DIR/crywm-<display>.sock`, JSON lines.
//! The protocol lives in `cry_common::ipc`. cry-bar and cry-dock subscribe
//! to state changes; anything can send actions.

use std::{
    io::{Read, Write},
    os::unix::net::{UnixListener, UnixStream},
    path::PathBuf,
};

use cry_common::ipc::{Event, Request, State, WinInfo, WsInfo};
use smithay::{
    desktop::Window,
    reexports::calloop::{generic::Generic, Interest, LoopHandle, Mode, PostAction},
    wayland::{compositor::with_states, shell::xdg::XdgToplevelSurfaceData},
};

use crate::state::{wd, CryState};

#[derive(Default)]
pub struct Ipc {
    pub path: Option<PathBuf>,
    subscribers: Vec<UnixStream>,
    last: String,
}

impl Drop for Ipc {
    fn drop(&mut self) {
        if let Some(p) = &self.path {
            let _ = std::fs::remove_file(p);
        }
    }
}

pub fn init(handle: &LoopHandle<'static, CryState>, socket_name: &str) -> std::io::Result<PathBuf> {
    let dir = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    let path = dir.join(format!("crywm-{socket_name}.sock"));
    let _ = std::fs::remove_file(&path);
    let listener = UnixListener::bind(&path)?;
    listener.set_nonblocking(true)?;
    let h2 = handle.clone();
    handle
        .insert_source(Generic::new(listener, Interest::READ, Mode::Level), move |_, l, _state| {
            while let Ok((stream, _)) = l.as_ref().accept() {
                let _ = stream.set_nonblocking(true);
                let mut buf: Vec<u8> = Vec::new();
                let res = h2.insert_source(Generic::new(stream, Interest::READ, Mode::Level), move |_, s, state: &mut CryState| {
                    let mut chunk = [0u8; 4096];
                    loop {
                        match s.as_ref().read(&mut chunk) {
                            Ok(0) => return Ok(PostAction::Remove),
                            Ok(n) => buf.extend_from_slice(&chunk[..n]),
                            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                            Err(_) => return Ok(PostAction::Remove),
                        }
                        if buf.len() > 1 << 20 {
                            return Ok(PostAction::Remove);
                        }
                    }
                    while let Some(nl) = buf.iter().position(|b| *b == b'\n') {
                        let line: Vec<u8> = buf.drain(..=nl).collect();
                        let reply = match serde_json::from_slice::<Request>(&line) {
                            Ok(req) => state.ipc_request(req, s.as_ref()),
                            Err(e) => Some(Event::Error { message: format!("bad request: {e}") }),
                        };
                        if let Some(ev) = reply {
                            send(s.as_ref(), &ev);
                        }
                    }
                    Ok(PostAction::Continue)
                });
                if let Err(e) = res {
                    tracing::warn!("ipc: {e}");
                }
            }
            Ok(PostAction::Continue)
        })
        .map_err(|e| std::io::Error::other(e.to_string()))?;
    Ok(path)
}

fn send(mut s: &UnixStream, ev: &Event) -> bool {
    let Ok(mut line) = serde_json::to_string(ev) else { return false };
    line.push('\n');
    s.write_all(line.as_bytes()).is_ok()
}

fn toplevel_ids(w: &Window) -> (String, String) {
    if let Some(x) = w.x11_surface() {
        let class = x.class();
        return (if class.is_empty() { x.instance() } else { class }, x.title());
    }
    w.toplevel()
        .map(|t| {
            with_states(t.wl_surface(), |s| {
                s.data_map
                    .get::<XdgToplevelSurfaceData>()
                    .map(|d| {
                        let d = d.lock().unwrap();
                        (d.app_id.clone().unwrap_or_default(), d.title.clone().unwrap_or_default())
                    })
                    .unwrap_or_default()
            })
        })
        .unwrap_or_default()
}

impl CryState {
    pub fn ipc_state(&self) -> State {
        let active = self.active_ws();
        let focused = self.focused_window();
        let mut windows = vec![];
        let mut workspaces = vec![];
        let mut order: Vec<usize> = (0..self.workspaces.len())
            .filter(|&i| self.outputs.iter().any(|(o, _)| o.name() == self.workspaces[i].output))
            .collect();
        order.sort_by_key(|&i| (self.outputs.iter().position(|(o, _)| o.name() == self.workspaces[i].output), self.workspaces[i].num));
        for i in order {
            let ws = &self.workspaces[i];
            workspaces.push(WsInfo {
                n: ws.num + 1,
                windows: ws.windows.len(),
                visible: self.output_of_ws(i).is_some(),
                focused: i == active,
                layout: ws.layout.name().into(),
                output: ws.output.clone(),
            });
            for w in &ws.windows {
                let (app_id, title) = toplevel_ids(w);
                let d = wd(w);
                windows.push(WinInfo {
                    id: d.id,
                    app_id,
                    title,
                    workspace: ws.num + 1,
                    output: ws.output.clone(),
                    focused: focused.as_ref() == Some(w),
                    floating: d.floating,
                    fullscreen: d.fullscreen,
                    rect: [d.target.loc.x, d.target.loc.y, d.target.size.w, d.target.size.h],
                    visible: self.output_of_ws(i).is_some(),
                });
            }
        }
        State {
            workspaces,
            windows,
            layout: self.workspaces.get(active).map(|w| w.layout.name()).unwrap_or("tile").into(),
            focused: focused.map(|w| wd(&w).id),
            recording: self.recording.is_some(),
        }
    }

    fn window_by_id(&self, id: u64) -> Option<(usize, Window)> {
        self.workspaces
            .iter()
            .enumerate()
            .find_map(|(i, ws)| ws.windows.iter().find(|w| wd(w).id == id).map(|w| (i, w.clone())))
    }

    fn ipc_request(&mut self, req: Request, stream: &UnixStream) -> Option<Event> {
        if self.locked.is_some() && matches!(req, Request::Focus { .. } | Request::Close { .. } | Request::Workspace { .. }) {
            return Some(Event::Error { message: "the session is locked".into() });
        }
        match req {
            Request::Get => Some(Event::State(self.ipc_state())),
            Request::Outputs => Some(Event::Outputs { outputs: self.ipc_outputs() }),
            Request::Subscribe => {
                let st = self.ipc_state();
                if send(stream, &Event::State(st)) {
                    if let Ok(c) = stream.try_clone() {
                        self.ipc.subscribers.push(c);
                    }
                }
                None
            }
            Request::Action { action } => match crate::input::parse_action(&action) {
                Some(a) => {
                    self.run_action(a);
                    Some(Event::Ok)
                }
                None => Some(Event::Error { message: format!("unknown action: {action}") }),
            },
            Request::Focus { id } => {
                let (ws, w) = self.window_by_id(id)?;
                self.show_ws(ws);
                self.focus(Some(w));
                self.arrange();
                Some(Event::Ok)
            }
            Request::Close { id } => {
                let (_, w) = self.window_by_id(id)?;
                if let Some(t) = w.toplevel() {
                    t.send_close();
                } else {
                    CryState::x11_close(&w);
                }
                Some(Event::Ok)
            }
            Request::Workspace { n, output } => {
                if let Some(oi) = self.outputs.iter().position(|(o, _)| o.name() == output) {
                    self.active_output = oi;
                }
                self.switch_workspace(n.clamp(1, 9) - 1);
                Some(Event::Ok)
            }
            Request::Capture { path, output } => {
                self.queue_capture(crate::capture::CaptureReq { path: path.into(), output, then: None });
                Some(Event::Ok)
            }
            Request::Clipboard { mime, path, text } => match crate::capture::clip_from(&mime, &path, text) {
                Ok(c) => {
                    self.set_clipboard(c);
                    Some(Event::Ok)
                }
                Err(message) => Some(Event::Error { message }),
            },
            Request::Record { path, output, region, fps } => match self.start_recording(path.into(), &output, region, fps) {
                Ok(()) => Some(Event::Ok),
                Err(message) => Some(Event::Error { message }),
            },
            Request::RecordStop => {
                self.stop_recording();
                Some(Event::Ok)
            }
            Request::Osd { kind, value, muted } => {
                self.ipc_broadcast(&Event::Osd { kind, value, muted });
                Some(Event::Ok)
            }
        }
    }

    pub fn ipc_broadcast(&mut self, ev: &Event) {
        self.ipc.subscribers.retain(|s| send(s, ev));
    }

    /// Called once per loop iteration: push the state to subscribers when it changed.
    pub fn ipc_tick(&mut self) {
        if self.ipc.subscribers.is_empty() {
            return;
        }
        let st = Event::State(self.ipc_state());
        let Ok(json) = serde_json::to_string(&st) else { return };
        if json != self.ipc.last {
            self.ipc.last = json;
            self.ipc_broadcast(&st);
        }
    }
}
