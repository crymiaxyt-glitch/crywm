//! tearminal — crywm's terminal.
//!
//! alacritty's terminal core (VT parsing, grid, scrollback) drawn with egui:
//! crisp box drawing, tabs, search, clickable links, live crywm theming.
//!
//!   tearminal                      your shell (sob if installed, else $SHELL)
//!   tearminal -e htop              run a program
//!   tearminal --hold -e make       keep the tab open after it exits
//!   tearminal -d ~/src             start in a folder

mod boxes;
mod keys;
mod palette;
mod session;

use std::{
    path::PathBuf,
    sync::mpsc::{channel, Receiver, Sender},
    time::{Duration, Instant, SystemTime},
};

use alacritty_terminal::{
    event::Event as TEvent,
    grid::{Dimensions, Scroll},
    index::{Column, Direction, Line, Point, Side},
    selection::{Selection, SelectionType},
    term::{cell::Flags, search::RegexSearch, viewport_to_point, TermMode},
    vte::ansi::{CursorShape, Rgb},
};
use cry_common::apps::{mtime, AppConfig, TearminalConfig};
use egui::{Align2, Color32, FontFamily, FontId, Key, Modifiers, Pos2, Rect, Sense, Stroke, Vec2};
use palette::Palette;
use session::{Dims, Session, Spawn};

const TAB_H: f32 = 34.0;

struct Cli {
    cmd: Option<(String, Vec<String>)>,
    cwd: Option<PathBuf>,
    hold: bool,
    title: Option<String>,
    app_id: String,
}

fn parse_cli() -> Cli {
    let mut cli = Cli { cmd: None, cwd: None, hold: false, title: None, app_id: "tearminal".into() };
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "-e" | "--command" | "-x" => {
                let rest: Vec<String> = args.by_ref().collect();
                if let Some((p, r)) = rest.split_first() {
                    cli.cmd = Some((p.clone(), r.to_vec()));
                }
            }
            "--hold" | "-H" => cli.hold = true,
            "-d" | "--working-directory" | "--cwd" => cli.cwd = args.next().map(|d| PathBuf::from(cry_common::walls::expand(&d))),
            "-T" | "--title" => cli.title = args.next(),
            "--class" | "--app-id" | "-a" => cli.app_id = args.next().unwrap_or(cli.app_id),
            "-v" | "--version" => {
                println!("tearminal {}", env!("CARGO_PKG_VERSION"));
                std::process::exit(0);
            }
            "-h" | "--help" => {
                println!(
                    "tearminal {} — crywm's terminal\n\n  tearminal [-e cmd args...] [--hold] [-d dir] [-T title] [--app-id id]\n\n\
                     keys: ctrl+shift+c/v copy/paste · ctrl+shift+t/w new/close tab · ctrl+tab or alt+1..9 switch tab\n      \
                     ctrl+shift+f search · ctrl+shift+=/-/0 zoom · shift+pgup/pgdn scroll · ctrl+click links\n\nconfig: {}",
                    env!("CARGO_PKG_VERSION"),
                    TearminalConfig::path().display()
                );
                std::process::exit(0);
            }
            other => {
                // `tearminal htop` works too
                let rest: Vec<String> = args.by_ref().collect();
                cli.cmd = Some((other.to_string(), rest));
            }
        }
    }
    cli
}

/// What a new tab runs.
fn default_shell(cfg: &TearminalConfig) -> (String, Vec<String>) {
    let mut parts = cfg.shell.split_whitespace().map(String::from);
    if let Some(p) = parts.next() {
        return (p, parts.collect());
    }
    // sob next to us, then on PATH, then $SHELL
    if let Some(p) = std::env::current_exe().ok().map(|e| e.with_file_name("sob")).filter(|p| p.is_file()) {
        return (p.to_string_lossy().into_owned(), vec![]);
    }
    if cry_common::which("sob") {
        return ("sob".into(), vec![]);
    }
    (std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into()), vec![])
}

fn font_file(family: &str, style: &str) -> Option<Vec<u8>> {
    let out = std::process::Command::new("fc-match").args(["-f", "%{file}", &format!("{family}:style={style}")]).output().ok()?;
    let path = String::from_utf8(out.stdout).ok()?;
    std::fs::read(path.trim()).ok()
}

fn install_fonts(ctx: &egui::Context, family: &str) {
    let mut defs = egui::FontDefinitions::default();
    let fallbacks = defs.families.get(&FontFamily::Monospace).cloned().unwrap_or_default();
    // fallbacks after the main font: icons, symbols, CJK, emoji (whatever is installed)
    let mut extra = vec![];
    for (key, mut path) in cry_common::fonts::fallbacks() {
        // the Mono variant keeps nerd icons one cell wide
        if key == "nerd" {
            let mono = path.with_file_name("SymbolsNerdFontMono-Regular.ttf");
            if mono.exists() {
                path = mono;
            }
        }
        if let Ok(b) = std::fs::read(&path) {
            defs.font_data.insert(key.into(), std::sync::Arc::new(egui::FontData::from_owned(b)));
            extra.push((key.to_string(), path.to_string_lossy().into_owned()));
        }
    }
    let mut have_regular = false;
    for (name, style) in [("tm", "Regular"), ("tm-b", "Bold"), ("tm-i", "Italic"), ("tm-bi", "Bold Italic")] {
        let mut fam = vec![];
        if let Some(b) = font_file(family, style) {
            defs.font_data.insert(name.into(), std::sync::Arc::new(egui::FontData::from_owned(b)));
            fam.push(name.to_string());
            if name == "tm" {
                have_regular = true;
            }
        } else if have_regular {
            fam.push("tm".to_string());
        }
        fam.extend(extra.iter().map(|(k, _)| k.clone()));
        fam.extend(fallbacks.iter().cloned());
        defs.families.insert(FontFamily::Name(name.into()), fam);
    }
    ctx.set_fonts(defs);
}

fn font_for(flags: Flags) -> FontFamily {
    FontFamily::Name(
        match (flags.contains(Flags::BOLD), flags.contains(Flags::ITALIC)) {
            (true, true) => "tm-bi",
            (true, false) => "tm-b",
            (false, true) => "tm-i",
            _ => "tm",
        }
        .into(),
    )
}

#[derive(Clone, Copy)]
struct Metrics {
    size: f32,
    cw: f32,
    ch: f32,
    row_h: f32,
}

struct Search {
    query: String,
    /// all matches (start, end) in grid coordinates, top to bottom
    matches: Vec<(Point, Point)>,
    current: Option<usize>,
    dirty: bool,
}

/// One cell after color resolution.
#[derive(Clone)]
struct Draw {
    c: char,
    extra: Option<String>,
    fg: Color32,
    bg: Option<Color32>,
    flags: Flags,
}

struct App {
    cfg: TearminalConfig,
    cfg_mtime: Option<SystemTime>,
    crywm_mtime: Option<SystemTime>,
    last_poll: Instant,
    pal: Palette,
    sessions: Vec<Session>,
    active: usize,
    next_id: u64,
    tx: Sender<(u64, TEvent)>,
    rx: Receiver<(u64, TEvent)>,
    zoom: f32,
    metrics: Option<Metrics>,
    blink_since: Instant,
    focused: bool,
    clipboard: egui_winit::clipboard::Clipboard,
    selecting: bool,
    last_click: Option<(Instant, Point, u8)>,
    /// mouse button currently reported to the app (mouse mode)
    reported: Option<u8>,
    last_motion: Option<Point>,
    wheel_acc: f32,
    search: Option<Search>,
    bell: Option<Instant>,
    hold: bool,
    title: String,
    fixed_title: Option<String>,
    first: Option<Spawn>,
}

impl App {
    fn new(cc: &eframe::CreationContext<'_>, cli: Cli) -> App {
        use raw_window_handle::HasDisplayHandle;
        let cfg = TearminalConfig::load();
        install_fonts(&cc.egui_ctx, &cfg.font_family);
        let (tx, rx) = channel();
        let clipboard = unsafe { egui_winit::clipboard::Clipboard::new(cc.display_handle().ok().map(|h| h.as_raw())) };
        let (program, args) = cli.cmd.clone().unwrap_or_else(|| default_shell(&cfg));
        let first = Spawn {
            program,
            args,
            cwd: cli.cwd.clone(),
            scrollback: cfg.scrollback,
            cursor: session::cursor_shape(&cfg.cursor),
            blink: cfg.cursor_blink,
        };
        App {
            pal: palette::load(&cfg.palette),
            cfg_mtime: mtime(&TearminalConfig::path()),
            crywm_mtime: mtime(&cry_common::config::config_path()),
            last_poll: Instant::now(),
            cfg,
            sessions: vec![],
            active: 0,
            next_id: 1,
            tx,
            rx,
            zoom: 0.0,
            metrics: None,
            blink_since: Instant::now(),
            focused: true,
            clipboard,
            selecting: false,
            last_click: None,
            reported: None,
            last_motion: None,
            wheel_acc: 0.0,
            search: None,
            bell: None,
            hold: cli.hold,
            title: String::new(),
            fixed_title: cli.title,
            first: Some(first),
        }
    }

    fn metrics(&mut self, ctx: &egui::Context) -> Metrics {
        let size = (self.cfg.font_size + self.zoom).clamp(6.0, 72.0);
        if let Some(m) = self.metrics {
            if m.size == size {
                return m;
            }
        }
        let fid = FontId::new(size, FontFamily::Name("tm".into()));
        let (cw, row_h) = ctx.fonts_mut(|f| (f.glyph_width(&fid, 'M'), f.row_height(&fid)));
        let ch = (size * self.cfg.line_height.clamp(0.9, 2.0)).round().max(row_h.ceil());
        let m = Metrics { size, cw, ch, row_h };
        self.metrics = Some(m);
        m
    }

    fn new_tab(&mut self, ctx: &egui::Context, dims: Dims, cell: (u16, u16)) {
        let spawn = self.first.take().unwrap_or_else(|| {
            let (program, args) = default_shell(&self.cfg);
            Spawn {
                program,
                args,
                cwd: self.sessions.get(self.active).and_then(|s| s.cwd()),
                scrollback: self.cfg.scrollback,
                cursor: session::cursor_shape(&self.cfg.cursor),
                blink: self.cfg.cursor_blink,
            }
        });
        let program = spawn.program.clone();
        match Session::spawn(self.next_id, ctx, self.tx.clone(), spawn, dims, cell) {
            Ok(s) => {
                self.next_id += 1;
                self.sessions.push(s);
                self.active = self.sessions.len() - 1;
            }
            Err(e) => {
                eprintln!("tearminal: could not start {program}: {e}");
                if self.sessions.is_empty() {
                    std::process::exit(1);
                }
            }
        }
    }

    fn poll_config(&mut self) {
        if self.last_poll.elapsed() < Duration::from_secs(1) {
            return;
        }
        self.last_poll = Instant::now();
        let m = mtime(&TearminalConfig::path());
        let c = mtime(&cry_common::config::config_path());
        if m != self.cfg_mtime || c != self.crywm_mtime {
            self.cfg_mtime = m;
            self.crywm_mtime = c;
            let new = TearminalConfig::load();
            self.metrics = None;
            self.pal = palette::load(&new.palette);
            self.cfg = new;
        }
    }

    fn pump_events(&mut self, ctx: &egui::Context) {
        while let Ok((id, e)) = self.rx.try_recv() {
            let Some(s) = self.sessions.iter_mut().find(|s| s.id == id) else { continue };
            match e {
                TEvent::Title(t) => s.title = t,
                TEvent::ResetTitle => s.title.clear(),
                TEvent::PtyWrite(t) => s.write(t.into_bytes()),
                TEvent::ClipboardStore(ty, text) => match ty {
                    alacritty_terminal::term::ClipboardType::Selection => self.clipboard.set_primary_text(text),
                    _ => self.clipboard.set_text(text),
                },
                TEvent::ClipboardLoad(ty, f) => {
                    let text = match ty {
                        alacritty_terminal::term::ClipboardType::Selection => self.clipboard.get_primary_text(),
                        _ => self.clipboard.get(),
                    }
                    .unwrap_or_default();
                    s.write(f(&text).into_bytes());
                }
                TEvent::ColorRequest(i, f) => {
                    let c = match i {
                        256 => self.pal.fg,
                        257 => self.pal.bg,
                        258 => self.pal.cursor,
                        i => palette::indexed(&self.pal, i.min(255) as u8),
                    };
                    s.write(f(Rgb { r: c.r(), g: c.g(), b: c.b() }).into_bytes());
                }
                TEvent::TextAreaSizeRequest(f) => {
                    let ws = s.window_size();
                    s.write(f(ws).into_bytes());
                }
                TEvent::Bell => self.bell = Some(Instant::now()),
                TEvent::Exit | TEvent::ChildExit(_) => s.exited = true,
                _ => {}
            }
        }
        if !self.hold {
            let before = self.sessions.len();
            self.sessions.retain(|s| !s.exited);
            if self.sessions.len() != before {
                self.active = self.active.min(self.sessions.len().saturating_sub(1));
            }
        }
        if self.sessions.is_empty() && self.first.is_none() {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }

    fn close_tab(&mut self, i: usize) {
        if i < self.sessions.len() {
            self.sessions.remove(i);
            self.active = self.active.min(self.sessions.len().saturating_sub(1));
            self.search = None;
        }
    }

    fn send(&mut self, bytes: Vec<u8>) {
        let Some(s) = self.sessions.get(self.active) else { return };
        {
            let mut t = s.term.lock();
            if t.grid().display_offset() != 0 {
                t.scroll_display(Scroll::Bottom);
            }
            t.selection = None;
        }
        s.write(bytes);
        self.blink_since = Instant::now();
    }

    fn copy_selection(&mut self) -> bool {
        let Some(s) = self.sessions.get(self.active) else { return false };
        let text = s.term.lock().selection_to_string();
        match text {
            Some(t) if !t.is_empty() => {
                self.clipboard.set_text(t);
                true
            }
            _ => false,
        }
    }

    fn paste(&mut self, text: Option<String>) {
        let Some(text) = text.filter(|t| !t.is_empty()) else { return };
        let bracketed = self.sessions.get(self.active).is_some_and(|s| s.term.lock().mode().contains(TermMode::BRACKETED_PASTE));
        self.send(keys::paste_bytes(&text, bracketed));
    }

    /// Our own key bindings. True if the key was used.
    fn shortcut(&mut self, ctx: &egui::Context, key: Key, m: Modifiers, dims: Dims, cell: (u16, u16)) -> bool {
        let cs = m.ctrl && m.shift && !m.alt;
        let n = self.sessions.len();
        match key {
            Key::C if cs => {
                self.copy_selection();
            }
            Key::V if cs => {
                let t = self.clipboard.get();
                self.paste(t);
            }
            Key::Insert if m.shift && !m.ctrl => {
                let t = self.clipboard.get_primary_text();
                self.paste(t);
            }
            Key::T if cs => self.new_tab(ctx, dims, cell),
            Key::W if cs => self.close_tab(self.active),
            Key::N if cs => {
                if let Ok(exe) = std::env::current_exe() {
                    let mut c = std::process::Command::new(exe);
                    if let Some(d) = self.sessions.get(self.active).and_then(|s| s.cwd()) {
                        c.arg("-d").arg(d);
                    }
                    let _ = c.spawn();
                }
            }
            Key::F if cs => {
                if self.search.is_none() {
                    self.search = Some(Search { query: String::new(), matches: vec![], current: None, dirty: false });
                } else {
                    self.search = None;
                }
            }
            Key::Equals | Key::Plus if cs || (m.ctrl && !m.alt && key == Key::Plus) => {
                self.zoom += 1.0;
            }
            Key::Minus if cs => self.zoom -= 1.0,
            Key::Num0 if cs => self.zoom = 0.0,
            Key::PageUp | Key::PageDown | Key::Home | Key::End if m.shift && !m.ctrl && !m.alt => {
                let Some(s) = self.sessions.get(self.active) else { return false };
                let mut t = s.term.lock();
                if t.mode().contains(TermMode::ALT_SCREEN) {
                    return false;
                }
                t.scroll_display(match key {
                    Key::PageUp => Scroll::PageUp,
                    Key::PageDown => Scroll::PageDown,
                    Key::Home => Scroll::Top,
                    _ => Scroll::Bottom,
                });
            }
            Key::PageUp if m.ctrl && !m.shift && n > 1 => self.active = (self.active + n - 1) % n,
            Key::PageDown if m.ctrl && !m.shift && n > 1 => self.active = (self.active + 1) % n,
            Key::Tab if m.ctrl && n > 1 => self.active = if m.shift { (self.active + n - 1) % n } else { (self.active + 1) % n },
            Key::Num1 | Key::Num2 | Key::Num3 | Key::Num4 | Key::Num5 | Key::Num6 | Key::Num7 | Key::Num8 | Key::Num9 if m.alt && !m.ctrl && n > 1 => {
                let i = match key {
                    Key::Num1 => 0,
                    Key::Num2 => 1,
                    Key::Num3 => 2,
                    Key::Num4 => 3,
                    Key::Num5 => 4,
                    Key::Num6 => 5,
                    Key::Num7 => 6,
                    Key::Num8 => 7,
                    _ => n - 1,
                };
                if i < n {
                    self.active = i;
                }
            }
            _ => return false,
        }
        true
    }

    fn refresh_search(&mut self) {
        let Some(search) = &mut self.search else { return };
        if !search.dirty {
            return;
        }
        search.dirty = false;
        search.matches.clear();
        search.current = None;
        if search.query.is_empty() {
            return;
        }
        let Some(s) = self.sessions.get(self.active) else { return };
        // plain text, case-insensitive unless the query has capitals
        let mut pat = String::new();
        if search.query.chars().all(|c| !c.is_uppercase()) {
            pat.push_str("(?i)");
        }
        for c in search.query.chars() {
            if "\\.+*?()|[]{}^$#&-~".contains(c) {
                pat.push('\\');
            }
            pat.push(c);
        }
        let Ok(mut re) = RegexSearch::new(&pat) else { return };
        let t = s.term.lock();
        let top = Point::new(t.grid().topmost_line(), Column(0));
        let bottom = t.grid().bottommost_line();
        let mut origin = top;
        while let Some(m) = t.search_next(&mut re, origin, Direction::Right, Side::Left, None) {
            let (a, b) = (*m.start(), *m.end());
            if search.matches.last().is_some_and(|l| l.0 == a) || search.matches.len() > 5000 {
                break;
            }
            search.matches.push((a, b));
            // continue after this match
            let next = if b.column.0 + 1 < t.columns() { Point::new(b.line, b.column + 1) } else { Point::new(b.line + 1, Column(0)) };
            if next.line > bottom {
                break;
            }
            origin = next;
        }
        // start at the newest match
        if !search.matches.is_empty() {
            search.current = Some(search.matches.len() - 1);
        }
        drop(t);
        self.jump_to_match();
    }

    fn jump_to_match(&mut self) {
        let Some(search) = &self.search else { return };
        let Some(i) = search.current else { return };
        let Some((a, _)) = search.matches.get(i).copied() else { return };
        if let Some(s) = self.sessions.get(self.active) {
            s.term.lock().scroll_to_point(a);
        }
    }

    fn step_search(&mut self, back: bool) {
        if let Some(search) = &mut self.search {
            let n = search.matches.len();
            if n == 0 {
                return;
            }
            let c = search.current.unwrap_or(n - 1);
            search.current = Some(if back { (c + n - 1) % n } else { (c + 1) % n });
        }
        self.jump_to_match();
    }

    // ───────────────────────────── drawing ─────────────────────────────

    fn tab_bar(&mut self, ui: &mut egui::Ui, r: Rect, dims: Dims, cell: (u16, u16)) {
        let p = ui.painter_at(r);
        let accent = self.pal.cursor;
        let fg = self.pal.fg;
        p.rect_filled(r, 0, self.pal.bg.gamma_multiply(0.6));
        p.line_segment([r.left_bottom(), r.right_bottom()], Stroke::new(1.0, fg.gamma_multiply(0.08)));
        let n = self.sessions.len();
        let plus_w = 34.0;
        let w = ((r.width() - plus_w - 16.0) / n as f32).min(220.0);
        let mut close = None;
        let mut activate = None;
        for i in 0..n {
            let tr = Rect::from_min_size(Pos2::new(r.left() + 8.0 + i as f32 * w, r.top() + 5.0), Vec2::new(w - 4.0, r.height() - 9.0));
            let resp = ui.interact(tr, ui.scope_id().with(("tab", i)), Sense::click());
            let cur = i == self.active;
            if cur {
                p.rect_filled(tr, 8, fg.gamma_multiply(0.09));
                p.rect_filled(Rect::from_min_size(Pos2::new(tr.left() + 10.0, tr.bottom() - 2.0), Vec2::new(tr.width() - 20.0, 2.0)), 1, accent);
            } else if resp.hovered() {
                p.rect_filled(tr, 8, fg.gamma_multiply(0.05));
            }
            let s = &self.sessions[i];
            let label = if !s.title.is_empty() { s.title.clone() } else { s.foreground().unwrap_or_else(|| s.program.clone()) };
            let label = if s.exited { format!("{label} (exited)") } else { label };
            let max = ((tr.width() - 40.0) / 7.2).max(3.0) as usize;
            let label: String = if label.chars().count() > max { label.chars().take(max.saturating_sub(1)).collect::<String>() + "…" } else { label };
            p.text(tr.left_center() + Vec2::new(12.0, 0.0), Align2::LEFT_CENTER, label, FontId::proportional(12.5), if cur { fg } else { fg.gamma_multiply(0.6) });
            // close ×
            let xr = Rect::from_center_size(tr.right_center() - Vec2::new(14.0, 0.0), Vec2::splat(16.0));
            if resp.hovered() || cur {
                let xh = ui.rect_contains_pointer(xr);
                if xh {
                    p.rect_filled(xr, 4, fg.gamma_multiply(0.12));
                }
                let c = fg.gamma_multiply(if xh { 0.9 } else { 0.45 });
                let d = 3.5;
                p.line_segment([xr.center() - Vec2::splat(d), xr.center() + Vec2::splat(d)], Stroke::new(1.3, c));
                p.line_segment([xr.center() + Vec2::new(-d, d), xr.center() + Vec2::new(d, -d)], Stroke::new(1.3, c));
            }
            if resp.clicked() {
                if resp.interact_pointer_pos().is_some_and(|q| xr.contains(q)) {
                    close = Some(i);
                } else {
                    activate = Some(i);
                }
            }
            if resp.middle_clicked() {
                close = Some(i);
            }
        }
        // +
        let pr = Rect::from_min_size(Pos2::new(r.left() + 8.0 + n as f32 * w, r.top() + 5.0), Vec2::new(plus_w - 6.0, r.height() - 9.0));
        let presp = ui.interact(pr, ui.scope_id().with("plus"), Sense::click());
        if presp.hovered() {
            p.rect_filled(pr, 8, fg.gamma_multiply(0.06));
        }
        let c = pr.center();
        p.line_segment([c - Vec2::new(5.0, 0.0), c + Vec2::new(5.0, 0.0)], Stroke::new(1.4, fg.gamma_multiply(0.6)));
        p.line_segment([c - Vec2::new(0.0, 5.0), c + Vec2::new(0.0, 5.0)], Stroke::new(1.4, fg.gamma_multiply(0.6)));
        if presp.clicked() {
            self.new_tab(ui.ctx(), dims, cell);
        }
        if let Some(i) = activate {
            self.active = i;
        }
        if let Some(i) = close {
            self.close_tab(i);
        }
    }

    fn draw_grid(&mut self, ui: &egui::Ui, area: Rect, m: Metrics, cursor_on: bool, url: Option<(usize, usize, usize)>) {
        let Some(s) = self.sessions.get(self.active) else { return };
        let p = ui.painter_at(area.expand(self.cfg.padding));
        let pal = &self.pal;
        let t = s.term.lock();
        let content = t.renderable_content();
        let offset = content.display_offset;
        let dims = s.dims;
        let mut rows: Vec<Vec<Draw>> = vec![vec![Draw { c: ' ', extra: None, fg: pal.fg, bg: None, flags: Flags::empty() }; dims.cols]; dims.rows];
        let sel = content.selection;
        let colors = content.colors;
        let search: Vec<(Point, Point)> = self.search.as_ref().map(|s| s.matches.clone()).unwrap_or_default();
        let current = self.search.as_ref().and_then(|s| s.current).and_then(|i| search.get(i).copied());
        for cell in content.display_iter {
            let vl = cell.point.line.0 + offset as i32;
            if vl < 0 || vl as usize >= dims.rows || cell.point.column.0 >= dims.cols {
                continue;
            }
            let c = &*cell;
            let mut fg = palette::resolve(pal, c.fg, colors);
            let mut bg = match c.bg {
                alacritty_terminal::vte::ansi::Color::Named(alacritty_terminal::vte::ansi::NamedColor::Background) if colors[257].is_none() => None,
                b => Some(palette::resolve(pal, b, colors)),
            };
            if c.flags.contains(Flags::DIM) {
                fg = fg.gamma_multiply(0.66);
            }
            if c.flags.contains(Flags::INVERSE) {
                let b = bg.unwrap_or(pal.bg);
                bg = Some(fg);
                fg = b;
            }
            if c.flags.contains(Flags::HIDDEN) {
                fg = Color32::TRANSPARENT;
            }
            let pt = cell.point;
            if sel.is_some_and(|r| r.contains(pt)) {
                bg = Some(pal.selection);
            }
            if let Some(&(a, b)) = search.iter().find(|(a, b)| *a <= pt && pt <= *b) {
                let is_cur = current == Some((a, b));
                bg = Some(if is_cur { Color32::from_rgb(255, 170, 60) } else { Color32::from_rgba_unmultiplied(255, 200, 80, 90) });
                if is_cur {
                    fg = Color32::BLACK;
                }
            }
            let extra = c.zerowidth().map(|z| z.iter().collect::<String>());
            rows[vl as usize][cell.point.column.0] = Draw { c: c.c, extra, fg, bg, flags: c.flags };
        }
        // cursor
        let cur = content.cursor;
        let cur_vl = cur.point.line.0 + offset as i32;
        let cursor_cell = (cur.shape != CursorShape::Hidden && cur_vl >= 0 && (cur_vl as usize) < dims.rows && cur.point.column.0 < dims.cols)
            .then_some((cur_vl as usize, cur.point.column.0));
        let shape = cur.shape;
        if let Some((r, c)) = cursor_cell {
            if self.focused && cursor_on && shape == CursorShape::Block {
                let d = &mut rows[r][c];
                d.bg = Some(pal.cursor);
                d.fg = pal.bg;
            }
        }
        drop(t);

        let (cw, ch) = (m.cw, m.ch);
        let at = |r: usize, c: usize| Pos2::new(area.left() + c as f32 * cw, area.top() + r as f32 * ch);
        let thin = (cw / 9.0).round().max(1.0);

        // backgrounds, merged into runs
        for (r, row) in rows.iter().enumerate() {
            let mut c = 0;
            while c < row.len() {
                let Some(bg) = row[c].bg else {
                    c += 1;
                    continue;
                };
                let start = c;
                while c < row.len() && row[c].bg == Some(bg) {
                    c += 1;
                }
                let a = at(r, start);
                // extend the last row/col background into the padding? no — keep it crisp
                p.rect_filled(Rect::from_min_max(a, Pos2::new(area.left() + c as f32 * cw, a.y + ch)), 0, bg);
            }
        }

        // text
        let ty = (ch - m.row_h) / 2.0;
        for (r, row) in rows.iter().enumerate() {
            let mut c = 0;
            while c < row.len() {
                let d = &row[c];
                if d.flags.contains(Flags::WIDE_CHAR_SPACER) || d.fg == Color32::TRANSPARENT {
                    c += 1;
                    continue;
                }
                let simple = |d: &Draw| (d.c.is_ascii_graphic() || d.c == ' ') && d.extra.is_none() && !d.flags.contains(Flags::WIDE_CHAR);
                if simple(d) {
                    // a run of plain ASCII with one style
                    let start = c;
                    let style = d.flags & (Flags::BOLD | Flags::ITALIC);
                    let fg = d.fg;
                    let mut s = String::new();
                    while c < row.len() && simple(&row[c]) && row[c].fg == fg && (row[c].flags & (Flags::BOLD | Flags::ITALIC)) == style {
                        s.push(row[c].c);
                        c += 1;
                    }
                    let trimmed = s.trim_end();
                    if !trimmed.is_empty() {
                        let pos = at(r, start) + Vec2::new(0.0, ty);
                        p.text(pos, Align2::LEFT_TOP, trimmed, FontId::new(m.size, font_for(style)), fg);
                    }
                    continue;
                }
                let w = if d.flags.contains(Flags::WIDE_CHAR) { 2.0 } else { 1.0 };
                let cell_r = Rect::from_min_size(at(r, c), Vec2::new(cw * w, ch));
                if !(self.cfg.crisp_boxes && boxes::handles(d.c) && boxes::draw(&p, cell_r, d.c, d.fg)) {
                    let mut s = d.c.to_string();
                    if let Some(e) = &d.extra {
                        s.push_str(e);
                    }
                    p.text(Pos2::new(cell_r.center().x, cell_r.top() + ty), Align2::CENTER_TOP, s, FontId::new(m.size, font_for(d.flags & (Flags::BOLD | Flags::ITALIC))), d.fg);
                }
                c += 1;
            }
            // underline / strike / undercurl
            for (c, d) in row.iter().enumerate() {
                if !d.flags.intersects(Flags::ALL_UNDERLINES | Flags::STRIKEOUT) {
                    continue;
                }
                let a = at(r, c);
                let base = a.y + ty + m.row_h - thin * 1.5;
                if d.flags.contains(Flags::UNDERCURL) {
                    let pts: Vec<Pos2> = (0..=4).map(|i| Pos2::new(a.x + i as f32 * cw / 4.0, base + if i % 2 == 0 { 0.0 } else { thin * 1.6 })).collect();
                    p.add(egui::epaint::PathShape::line(pts, Stroke::new(thin, d.fg)));
                } else if d.flags.intersects(Flags::ALL_UNDERLINES) {
                    p.rect_filled(Rect::from_min_size(Pos2::new(a.x, base), Vec2::new(cw, thin)), 0, d.fg);
                    if d.flags.contains(Flags::DOUBLE_UNDERLINE) {
                        p.rect_filled(Rect::from_min_size(Pos2::new(a.x, base - thin * 2.0), Vec2::new(cw, thin)), 0, d.fg);
                    }
                }
                if d.flags.contains(Flags::STRIKEOUT) {
                    p.rect_filled(Rect::from_min_size(Pos2::new(a.x, a.y + ch / 2.0), Vec2::new(cw, thin)), 0, d.fg);
                }
            }
        }

        // hovered link
        if let Some((r, c0, c1)) = url {
            let a = at(r, c0);
            p.rect_filled(Rect::from_min_size(Pos2::new(a.x, a.y + ty + m.row_h - thin), Vec2::new((c1 - c0) as f32 * cw, thin)), 0, pal.cursor);
        }

        // cursor (non-block shapes, or unfocused outline)
        if let Some((r, c)) = cursor_cell {
            let cr = Rect::from_min_size(at(r, c), Vec2::new(cw, ch));
            if !self.focused {
                p.rect_stroke(cr.shrink(0.5), 1, Stroke::new(1.0, pal.cursor), egui::StrokeKind::Inside);
            } else if cursor_on {
                let w = (cw / 6.0).round().max(2.0);
                match shape {
                    CursorShape::Beam => {
                        p.rect_filled(Rect::from_min_size(cr.min, Vec2::new(w, ch)), 1, pal.cursor);
                    }
                    CursorShape::Underline => {
                        p.rect_filled(Rect::from_min_size(Pos2::new(cr.left(), cr.bottom() - w), Vec2::new(cw, w)), 1, pal.cursor);
                    }
                    CursorShape::HollowBlock => {
                        p.rect_stroke(cr.shrink(0.5), 1, Stroke::new(1.0, pal.cursor), egui::StrokeKind::Inside);
                    }
                    _ => {}
                }
            }
        }
    }

    /// The text of viewport row `r`.
    fn row_text(&self, r: usize) -> String {
        let Some(s) = self.sessions.get(self.active) else { return String::new() };
        let t = s.term.lock();
        let offset = t.grid().display_offset();
        let line = Line(r as i32) - offset;
        let cols = t.columns();
        (0..cols).map(|c| t.grid()[line][Column(c)].c).collect()
    }
}

/// A URL in `text` covering column `col`: (start, end exclusive, url)
fn url_at(text: &str, col: usize) -> Option<(usize, usize, String)> {
    let chars: Vec<char> = text.chars().collect();
    let s: String = chars.iter().collect();
    for scheme in ["https://", "http://", "file://", "ftp://"] {
        let mut from = 0;
        while let Some(i) = s[from..].find(scheme) {
            let start_b = from + i;
            let start = s[..start_b].chars().count();
            let mut end = start;
            while end < chars.len() && !chars[end].is_whitespace() && !"<>\"'`│".contains(chars[end]) {
                end += 1;
            }
            // trailing punctuation isn't part of the link
            while end > start && ".,;:!?)]}".contains(chars[end - 1]) {
                // keep a ')' that closes a '(' inside the link
                if chars[end - 1] == ')' && chars[start..end].iter().filter(|c| **c == '(').count() > chars[start..end - 1].iter().filter(|c| **c == ')').count() {
                    break;
                }
                end -= 1;
            }
            if col >= start && col < end {
                return Some((start, end, chars[start..end].iter().collect()));
            }
            from = start_b + scheme.len();
        }
    }
    None
}

impl eframe::App for App {
    fn clear_color(&self, _: &egui::Visuals) -> [f32; 4] {
        [0.0, 0.0, 0.0, 0.0]
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.poll_config();
        let m = self.metrics(&ctx);
        let full = ui.max_rect();
        let pad = self.cfg.padding;
        let show_tabs = self.sessions.len() > 1;
        let term_outer = if show_tabs { Rect::from_min_max(Pos2::new(full.left(), full.top() + TAB_H), full.max) } else { full };
        let inner = term_outer.shrink(pad);
        let dims = Dims { cols: ((inner.width() / m.cw).floor() as usize).max(2), rows: ((inner.height() / m.ch).floor() as usize).max(1) };
        let cell = (m.cw.round() as u16, m.ch.round() as u16);
        if self.sessions.is_empty() && self.first.is_some() {
            self.new_tab(&ctx, dims, cell);
        }
        self.pump_events(&ctx);
        if self.sessions.is_empty() {
            return;
        }
        self.active = self.active.min(self.sessions.len() - 1);
        if let Some(s) = self.sessions.get_mut(self.active) {
            s.resize(dims, cell);
        }
        let area = Rect::from_min_size(inner.min, Vec2::new(dims.cols as f32 * m.cw, dims.rows as f32 * m.ch));

        // background
        let painter = ui.painter().clone();
        let mut bg = self.pal.bg.gamma_multiply(self.cfg.opacity.clamp(0.1, 1.0));
        if let Some(b) = self.bell {
            let k = 1.0 - b.elapsed().as_secs_f32() / 0.25;
            if k > 0.0 {
                bg = bg.lerp_to_gamma(self.pal.fg.gamma_multiply(0.25), k * 0.5);
                ctx.request_repaint();
            } else {
                self.bell = None;
            }
        }
        painter.rect_filled(full, 0, bg);

        // focus in/out
        let focused = ctx.input(|i| i.focused);
        if focused != self.focused {
            self.focused = focused;
            self.blink_since = Instant::now();
            if let Some(s) = self.sessions.get(self.active) {
                if s.term.lock().mode().contains(TermMode::FOCUS_IN_OUT) {
                    s.write(if focused { b"\x1b[I".to_vec() } else { b"\x1b[O".to_vec() });
                }
            }
        }

        // ── keyboard ──
        let (events, mods) = ctx.input(|i| (i.events.clone(), i.modifiers));
        let mode = *self.sessions[self.active].term.lock().mode();
        let mut swallow = false;
        for ev in &events {
            match ev {
                egui::Event::Key { key, pressed: true, modifiers, .. } => {
                    if self.shortcut(&ctx, *key, *modifiers, dims, cell) {
                        if keys::swallows_text(*key, *modifiers) {
                            swallow = true;
                        }
                        continue;
                    }
                    if let Some(search) = &mut self.search {
                        match key {
                            Key::Escape => self.search = None,
                            Key::Enter => self.step_search(!modifiers.shift),
                            Key::ArrowUp => self.step_search(true),
                            Key::ArrowDown => self.step_search(false),
                            Key::Backspace => {
                                search.query.pop();
                                search.dirty = true;
                            }
                            _ => {}
                        }
                        continue;
                    }
                    if self.sessions.is_empty() {
                        break;
                    }
                    let km = keys::Modes { app_cursor: mode.contains(TermMode::APP_CURSOR) };
                    if let Some(b) = keys::key_bytes(*key, *modifiers, km) {
                        self.send(b);
                    }
                    if keys::swallows_text(*key, *modifiers) {
                        swallow = true;
                    }
                }
                egui::Event::Text(t) => {
                    if let Some(search) = &mut self.search {
                        search.query.push_str(t);
                        search.dirty = true;
                    } else if swallow {
                        swallow = false;
                    } else {
                        self.send(t.clone().into_bytes());
                    }
                }
                // plain Ctrl+C / Ctrl+X / Ctrl+V go to the program
                egui::Event::Copy if self.search.is_none() => self.send(vec![0x03]),
                egui::Event::Cut if self.search.is_none() => self.send(vec![0x18]),
                egui::Event::Paste(_) if self.search.is_none() => self.send(vec![0x16]),
                _ => {}
            }
        }
        if self.sessions.is_empty() {
            return;
        }
        self.active = self.active.min(self.sessions.len() - 1);
        self.refresh_search();

        // ── tabs ──
        if self.sessions.len() > 1 {
            self.tab_bar(ui, Rect::from_min_size(full.min, Vec2::new(full.width(), TAB_H)), dims, cell);
            if self.sessions.is_empty() {
                return;
            }
            self.active = self.active.min(self.sessions.len() - 1);
        }

        // ── mouse ──
        let resp = ui.interact(term_outer, ui.scope_id().with("term"), Sense::click_and_drag());
        let hover = ctx.input(|i| i.pointer.hover_pos());
        let mode = *self.sessions[self.active].term.lock().mode();
        let offset = self.sessions[self.active].term.lock().grid().display_offset();
        let cell_at = |pos: Pos2| -> (usize, usize, Side) {
            let x = ((pos.x - area.left()) / m.cw).max(0.0);
            let y = ((pos.y - area.top()) / m.ch).max(0.0);
            let col = (x as usize).min(dims.cols - 1);
            let row = (y as usize).min(dims.rows - 1);
            let side = if x.fract() < 0.5 { Side::Left } else { Side::Right };
            (row, col, side)
        };
        let to_point = |row: usize, col: usize| viewport_to_point(offset, Point::new(row, Column(col)));
        let mouse_mode = mode.intersects(TermMode::MOUSE_MODE) && !mods.shift;
        let sgr = mode.contains(TermMode::SGR_MOUSE);
        let report = |this: &mut App, button: u8, row: usize, col: usize, pressed: bool, m: Modifiers| {
            let bytes = if sgr {
                keys::sgr_mouse(button, col, row, pressed, m)
            } else {
                // X10/normal encoding (limited to 223 columns)
                let b = if pressed { button } else { 3 } + 32;
                vec![0x1b, b'[', b'M', b, (col.min(222) + 33) as u8, (row.min(222) + 33) as u8]
            };
            if let Some(s) = this.sessions.get(this.active) {
                s.write(bytes);
            }
        };

        // links: ctrl+hover
        let mut url_hover = None;
        if let (Some(pos), true) = (hover, mods.ctrl && term_outer.contains(hover.unwrap_or_default())) {
            let (row, col, _) = cell_at(pos);
            if let Some((a, b, u)) = url_at(&self.row_text(row), col) {
                url_hover = Some((row, a, b, u));
                ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
            }
        } else if hover.is_some_and(|p| term_outer.contains(p)) {
            ctx.set_cursor_icon(egui::CursorIcon::Text);
        }

        for ev in &events {
            match ev {
                egui::Event::MouseWheel { unit, delta, modifiers, .. } if hover.is_some_and(|p| term_outer.contains(p)) => {
                    let lines = match unit {
                        egui::MouseWheelUnit::Point => delta.y / m.ch,
                        egui::MouseWheelUnit::Line => delta.y * 3.0,
                        egui::MouseWheelUnit::Page => delta.y * dims.rows as f32,
                    };
                    if modifiers.ctrl {
                        self.zoom += delta.y.signum();
                        continue;
                    }
                    self.wheel_acc += lines;
                    let n = self.wheel_acc.trunc() as i32;
                    if n == 0 {
                        continue;
                    }
                    self.wheel_acc -= n as f32;
                    let (row, col, _) = cell_at(hover.unwrap());
                    if mouse_mode {
                        for _ in 0..n.abs() {
                            report(self, if n > 0 { 64 } else { 65 }, row, col, true, *modifiers);
                        }
                    } else if mode.contains(TermMode::ALT_SCREEN) && mode.contains(TermMode::ALTERNATE_SCROLL) {
                        let key = if n > 0 { Key::ArrowUp } else { Key::ArrowDown };
                        let km = keys::Modes { app_cursor: mode.contains(TermMode::APP_CURSOR) };
                        let mut b = vec![];
                        for _ in 0..n.abs() {
                            b.extend(keys::key_bytes(key, Modifiers::NONE, km).unwrap_or_default());
                        }
                        self.sessions[self.active].write(b);
                    } else {
                        self.sessions[self.active].term.lock().scroll_display(Scroll::Delta(n));
                    }
                }
                egui::Event::PointerButton { pos, button, pressed, modifiers } if term_outer.contains(*pos) || !*pressed => {
                    let (row, col, side) = cell_at(*pos);
                    let b = match button {
                        egui::PointerButton::Primary => 0,
                        egui::PointerButton::Middle => 1,
                        egui::PointerButton::Secondary => 2,
                        _ => continue,
                    };
                    if mouse_mode {
                        if *pressed {
                            self.reported = Some(b);
                            report(self, b, row, col, true, *modifiers);
                        } else if self.reported.take().is_some() {
                            report(self, b, row, col, false, *modifiers);
                        }
                        continue;
                    }
                    match (b, *pressed) {
                        (0, true) => {
                            if modifiers.ctrl {
                                if let Some((_, _, _, u)) = &url_hover {
                                    let _ = std::process::Command::new("xdg-open").arg(u).spawn();
                                    continue;
                                }
                            }
                            let pt = to_point(row, col);
                            let clicks = match self.last_click {
                                Some((t, p, n)) if t.elapsed() < Duration::from_millis(400) && p == pt => n % 3 + 1,
                                _ => 1,
                            };
                            self.last_click = Some((Instant::now(), pt, clicks));
                            let ty = match clicks {
                                2 => SelectionType::Semantic,
                                3 => SelectionType::Lines,
                                _ => SelectionType::Simple,
                            };
                            let mut t = self.sessions[self.active].term.lock();
                            let mut sel = Selection::new(if modifiers.alt { SelectionType::Block } else { ty }, pt, side);
                            if clicks > 1 {
                                sel.update(pt, side);
                                t.selection = Some(sel);
                            } else {
                                t.selection = Some(sel);
                            }
                            self.selecting = true;
                        }
                        (0, false) => {
                            if self.selecting {
                                self.selecting = false;
                                let text = self.sessions[self.active].term.lock().selection_to_string().filter(|t| !t.is_empty());
                                match text {
                                    Some(t) if self.cfg.copy_on_select => {
                                        self.clipboard.set_primary_text(t.clone());
                                        self.clipboard.set_text(t);
                                    }
                                    Some(t) => self.clipboard.set_primary_text(t),
                                    // a click without a drag clears the selection
                                    None => self.sessions[self.active].term.lock().selection = None,
                                }
                            }
                        }
                        (1, true) => {
                            let t = self.clipboard.get_primary_text();
                            self.paste(t);
                        }
                        _ => {}
                    }
                }
                egui::Event::PointerMoved(pos) => {
                    let (row, col, side) = cell_at(*pos);
                    if mouse_mode && (mode.contains(TermMode::MOUSE_MOTION) || (mode.contains(TermMode::MOUSE_DRAG) && self.reported.is_some())) {
                        let pt = to_point(row, col);
                        if self.last_motion != Some(pt) && term_outer.contains(*pos) {
                            self.last_motion = Some(pt);
                            let b = self.reported.unwrap_or(3) + 32;
                            report(self, b, row, col, true, mods);
                        }
                    } else if self.selecting {
                        let mut t = self.sessions[self.active].term.lock();
                        // drag past the edges scrolls
                        if pos.y < area.top() {
                            t.scroll_display(Scroll::Delta(1));
                        } else if pos.y > area.bottom() {
                            t.scroll_display(Scroll::Delta(-1));
                        }
                        let off = t.grid().display_offset();
                        let pt = viewport_to_point(off, Point::new(row, Column(col)));
                        if let Some(sel) = &mut t.selection {
                            sel.update(pt, side);
                        }
                    }
                }
                _ => {}
            }
        }
        let _ = resp;

        // ── draw ──
        let blink = self.cfg.cursor_blink && self.sessions[self.active].term.lock().cursor_style().blinking;
        let idle = self.blink_since.elapsed();
        let cursor_on = !blink || idle > Duration::from_secs(12) || (idle.as_millis() / 530) % 2 == 0;
        if blink && idle <= Duration::from_secs(12) && self.focused {
            ctx.request_repaint_after(Duration::from_millis(530 - (idle.as_millis() % 530) as u64));
        }
        let url = url_hover.as_ref().map(|(r, a, b, _)| (*r, *a, *b));
        self.draw_grid(ui, area, m, cursor_on, url);

        // scrollback position
        if offset > 0 {
            let total = self.sessions[self.active].term.lock().grid().history_size().max(1);
            let h = (area.height() * dims.rows as f32 / (total + dims.rows) as f32).max(24.0);
            let y = area.bottom() - h - (area.height() - h) * (offset as f32 / total as f32);
            painter.rect_filled(Rect::from_min_size(Pos2::new(term_outer.right() - 5.0, y), Vec2::new(3.0, h)), 2, self.pal.fg.gamma_multiply(0.35));
        }

        // search bar
        if let Some(search) = &self.search {
            let r = Rect::from_min_size(Pos2::new(term_outer.right() - 340.0, term_outer.top() + 8.0), Vec2::new(328.0, 34.0));
            painter.rect_filled(r, 10, self.pal.bg.lerp_to_gamma(self.pal.fg, 0.08));
            painter.rect_stroke(r, 10, Stroke::new(1.0, self.pal.cursor.gamma_multiply(0.7)), egui::StrokeKind::Inside);
            let q = if search.query.is_empty() { "find…".to_string() } else { search.query.clone() };
            painter.text(r.left_center() + Vec2::new(12.0, 0.0), Align2::LEFT_CENTER, &q, FontId::new(13.0, FontFamily::Name("tm".into())), if search.query.is_empty() { self.pal.fg.gamma_multiply(0.4) } else { self.pal.fg });
            let count = match (search.current, search.matches.len()) {
                (_, 0) if !search.query.is_empty() => "no matches".to_string(),
                (Some(i), n) => format!("{}/{n}", i + 1),
                _ => String::new(),
            };
            painter.text(r.right_center() - Vec2::new(12.0, 0.0), Align2::RIGHT_CENTER, count, FontId::proportional(12.0), self.pal.fg.gamma_multiply(0.55));
        }

        // window title
        let s = &self.sessions[self.active];
        let title = self.fixed_title.clone().unwrap_or_else(|| if s.title.is_empty() { format!("tearminal — {}", s.program) } else { s.title.clone() });
        if title != self.title {
            self.title = title.clone();
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title));
        }
    }
}

fn main() -> eframe::Result {
    let cli = parse_cli();
    let icon = image::load_from_memory(include_bytes!("../../../assets/tearminal-64.png")).ok().map(|i| {
        let i = i.to_rgba8();
        egui::IconData { width: i.width(), height: i.height(), rgba: i.into_raw() }
    });
    let mut vp = egui::ViewportBuilder::default()
        .with_title("tearminal")
        .with_app_id(cli.app_id.clone())
        .with_inner_size([900.0, 560.0])
        .with_min_inner_size([240.0, 120.0])
        .with_transparent(true);
    if let Some(i) = icon {
        vp = vp.with_icon(i);
    }
    let opts = eframe::NativeOptions { viewport: vp, ..Default::default() };
    eframe::run_native("tearminal", opts, Box::new(|cc| Ok(Box::new(App::new(cc, cli)))))
}

#[cfg(test)]
mod tests {
    use super::url_at;

    #[test]
    fn urls() {
        let t = "see https://example.com/a_(b), ok";
        let (a, b, u) = url_at(t, 6).unwrap();
        assert_eq!(u, "https://example.com/a_(b)");
        assert_eq!((a, b), (4, 29));
        assert!(url_at(t, 1).is_none());
        assert_eq!(url_at("(http://x.io).", 3).unwrap().2, "http://x.io");
    }
}
