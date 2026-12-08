//! One shell in a pty with its terminal state (one per tab).

use std::{
    borrow::Cow,
    path::PathBuf,
    sync::{mpsc::Sender, Arc},
};

use alacritty_terminal::{
    event::{Event, EventListener, Notify, OnResize, WindowSize},
    event_loop::{EventLoop, Notifier},
    grid::Dimensions,
    sync::FairMutex,
    term::{self, Term},
    tty,
    vte::ansi::{CursorShape, CursorStyle},
};

/// Forwards terminal events to the UI thread and wakes it.
#[derive(Clone)]
pub struct Listener {
    id: u64,
    tx: Sender<(u64, Event)>,
    ctx: egui::Context,
}

impl EventListener for Listener {
    fn send_event(&self, e: Event) {
        let _ = self.tx.send((self.id, e));
        self.ctx.request_repaint();
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Dims {
    pub cols: usize,
    pub rows: usize,
}

impl Dimensions for Dims {
    fn total_lines(&self) -> usize {
        self.rows
    }
    fn screen_lines(&self) -> usize {
        self.rows
    }
    fn columns(&self) -> usize {
        self.cols
    }
}

pub struct Session {
    pub id: u64,
    pub term: Arc<FairMutex<Term<Listener>>>,
    notifier: Notifier,
    pub pid: u32,
    pub title: String,
    pub dims: Dims,
    cell: (u16, u16),
    pub exited: bool,
    /// the program it runs, for the tab label when there's no title
    pub program: String,
}

pub struct Spawn {
    pub program: String,
    pub args: Vec<String>,
    pub cwd: Option<PathBuf>,
    pub scrollback: usize,
    pub cursor: CursorShape,
    pub blink: bool,
}

pub fn cursor_shape(name: &str) -> CursorShape {
    match name {
        "block" => CursorShape::Block,
        "underline" => CursorShape::Underline,
        _ => CursorShape::Beam,
    }
}

impl Session {
    pub fn spawn(id: u64, ctx: &egui::Context, tx: Sender<(u64, Event)>, s: Spawn, dims: Dims, cell: (u16, u16)) -> std::io::Result<Session> {
        let listener = Listener { id, tx, ctx: ctx.clone() };
        let config = term::Config {
            scrolling_history: s.scrollback,
            default_cursor_style: CursorStyle { shape: s.cursor, blinking: s.blink },
            ..Default::default()
        };
        let term = Arc::new(FairMutex::new(Term::new(config, &dims, listener.clone())));
        let mut env = std::collections::HashMap::new();
        env.insert("TERM".into(), "xterm-256color".into());
        env.insert("COLORTERM".into(), "truecolor".into());
        env.insert("TERM_PROGRAM".into(), "tearminal".into());
        env.insert("TERM_PROGRAM_VERSION".into(), env!("CARGO_PKG_VERSION").into());
        let opts = tty::Options {
            shell: Some(tty::Shell::new(s.program.clone(), s.args.clone())),
            working_directory: s.cwd.clone(),
            drain_on_exit: true,
            env,
            ..Default::default()
        };
        let ws = WindowSize { num_lines: dims.rows as u16, num_cols: dims.cols as u16, cell_width: cell.0, cell_height: cell.1 };
        let pty = tty::new(&opts, ws, id)?;
        let pid = pty.child().id();
        let el = EventLoop::new(term.clone(), listener, pty, true, false)?;
        let notifier = Notifier(el.channel());
        el.spawn();
        let program = std::path::Path::new(&s.program).file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or(s.program);
        Ok(Session { id, term, notifier, pid, title: String::new(), dims, cell, exited: false, program })
    }

    pub fn write(&self, bytes: impl Into<Cow<'static, [u8]>>) {
        self.notifier.notify(bytes);
    }

    pub fn resize(&mut self, dims: Dims, cell: (u16, u16)) {
        if dims == self.dims && cell == self.cell {
            return;
        }
        self.dims = dims;
        self.cell = cell;
        self.term.lock().resize(dims);
        self.notifier.on_resize(WindowSize { num_lines: dims.rows as u16, num_cols: dims.cols as u16, cell_width: cell.0, cell_height: cell.1 });
    }

    pub fn window_size(&self) -> WindowSize {
        WindowSize { num_lines: self.dims.rows as u16, num_cols: self.dims.cols as u16, cell_width: self.cell.0, cell_height: self.cell.1 }
    }

    /// The shell's current directory (new tabs open there).
    pub fn cwd(&self) -> Option<PathBuf> {
        std::fs::read_link(format!("/proc/{}/cwd", self.pid)).ok()
    }

    /// Name of what's running in the foreground (e.g. "vim"), for the tab label.
    pub fn foreground(&self) -> Option<String> {
        // field 8 of /proc/<pid>/stat is the foreground process group of the tty
        let stat = std::fs::read_to_string(format!("/proc/{}/stat", self.pid)).ok()?;
        let after = stat.rsplit_once(')')?.1;
        let tpgid: i32 = after.split_whitespace().nth(5)?.parse().ok()?;
        if tpgid <= 0 || tpgid as u32 == self.pid {
            return None;
        }
        let comm = std::fs::read_to_string(format!("/proc/{tpgid}/comm")).ok()?;
        Some(comm.trim().to_string())
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.notifier.0.send(alacritty_terminal::event_loop::Msg::Shutdown);
    }
}
