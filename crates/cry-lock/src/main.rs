//! cry-lock — the crywm lock screen.
//!
//! Takes an ext-session-lock, draws a blurred wallpaper with a clock on every
//! output and asks for the password on the focused one. Only a password PAM
//! accepts ends the lock; if this program dies, crywm stays locked.

mod pam;

use cry_shell::{
    egui::{self, Align2, Color32, FontId, Pos2, Rect, Stroke, TextureHandle, Vec2},
    style, App, Frame, Outputs, Spec, Waker,
};
use std::{
    collections::HashMap,
    sync::mpsc::{channel, Receiver, Sender},
    time::{Duration, Instant},
};

enum Msg {
    Wall(egui::ColorImage),
    Auth(Result<(), String>),
}

#[derive(PartialEq)]
enum St {
    Idle,
    Checking,
    Failed(String, Instant),
}

struct Lock {
    user: String,
    name: String,
    pw: String,
    st: St,
    fails: u32,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
    waker: Waker,
    wall: Option<egui::ColorImage>,
    tex: HashMap<u64, TextureHandle>,
    unlock: bool,
    start: Instant,
}

impl Drop for Lock {
    fn drop(&mut self) {
        self.clear_pw();
    }
}

fn who() -> (String, String) {
    unsafe {
        let pw = libc::getpwuid(libc::getuid());
        if pw.is_null() {
            let u = std::env::var("USER").unwrap_or_default();
            return (u.clone(), u);
        }
        let user = std::ffi::CStr::from_ptr((*pw).pw_name).to_string_lossy().into_owned();
        let gecos = if (*pw).pw_gecos.is_null() { String::new() } else { std::ffi::CStr::from_ptr((*pw).pw_gecos).to_string_lossy().into_owned() };
        let real = gecos.split(',').next().unwrap_or("").trim().to_string();
        (user.clone(), if real.is_empty() { user } else { real })
    }
}

/// The wallpaper crywm shows, heavily blurred (downscale, then smooth upscale).
fn load_wall(tx: Sender<Msg>, waker: Waker) {
    std::thread::spawn(move || {
        let note = std::fs::read_to_string(cry_common::ipc::wallpaper_note()).ok().map(|s| std::path::PathBuf::from(s.trim()));
        let path = note.filter(|p| p.is_file()).or_else(|| {
            let cfg = cry_common::config::Config::load().unwrap_or_default();
            cry_common::walls::collect(&cfg.look.wallpaper).into_iter().next()
        });
        let Some(path) = path else { return };
        let Ok(img) = image::open(&path) else { return };
        let small = img.thumbnail(40, 40);
        let (w, h) = (small.width() * 8, small.height() * 8);
        let big = image::imageops::resize(&small.to_rgba8(), w, h, image::imageops::FilterType::Gaussian);
        let ci = egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], big.as_raw());
        let _ = tx.send(Msg::Wall(ci));
        waker.wake();
    });
}

impl Lock {
    fn new(waker: Waker) -> Lock {
        let (tx, rx) = channel();
        load_wall(tx.clone(), waker.clone());
        let (user, name) = who();
        Lock { user, name, pw: String::new(), st: St::Idle, fails: 0, tx, rx, waker, wall: None, tex: HashMap::new(), unlock: false, start: Instant::now() }
    }

    fn clear_pw(&mut self) {
        let mut b = std::mem::take(&mut self.pw).into_bytes();
        pam::wipe(&mut b);
    }

    fn submit(&mut self) {
        if self.pw.is_empty() || self.st == St::Checking {
            return;
        }
        self.st = St::Checking;
        let pw = std::mem::take(&mut self.pw).into_bytes();
        let (user, tx, waker) = (self.user.clone(), self.tx.clone(), self.waker.clone());
        std::thread::spawn(move || {
            let r = pam::authenticate(&user, pw);
            let _ = tx.send(Msg::Auth(r));
            waker.wake();
        });
    }

    fn keys(&mut self, ui: &egui::Ui) {
        let events = ui.input(|i| i.events.clone());
        for e in events {
            match e {
                egui::Event::Text(t) if self.st != St::Checking => {
                    if matches!(self.st, St::Failed(..)) {
                        self.st = St::Idle;
                    }
                    if self.pw.chars().count() < 256 {
                        self.pw.push_str(&t);
                    }
                }
                egui::Event::Key { key, pressed: true, modifiers, .. } if self.st != St::Checking => match key {
                    egui::Key::Backspace if modifiers.ctrl => self.clear_pw(),
                    egui::Key::Backspace => {
                        self.pw.pop();
                    }
                    egui::Key::Escape => {
                        self.clear_pw();
                        self.st = St::Idle;
                    }
                    egui::Key::Enter => self.submit(),
                    _ => {}
                },
                _ => {}
            }
        }
    }
}

/// `inner` scaled to cover `outer`, centered.
fn cover(outer: Rect, size: Vec2) -> Rect {
    let s = (outer.width() / size.x).max(outer.height() / size.y);
    Rect::from_center_size(outer.center(), size * s)
}

fn with_alpha(c: Color32, a: f32) -> Color32 {
    Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), (c.a() as f32 * a.clamp(0.0, 1.0)) as u8)
}

impl App for Lock {
    fn outputs(&self) -> Outputs {
        Outputs::All
    }
    fn session_lock(&self) -> bool {
        true
    }
    fn spec(&self, _: &str) -> Spec {
        Spec { namespace: "cry-lock".into(), ..Default::default() }
    }

    fn poll(&mut self) -> bool {
        let mut changed = false;
        while let Ok(m) = self.rx.try_recv() {
            changed = true;
            match m {
                Msg::Wall(img) => {
                    self.wall = Some(img);
                    self.tex.clear();
                }
                Msg::Auth(Ok(())) => self.unlock = true,
                Msg::Auth(Err(e)) => {
                    self.fails += 1;
                    let msg = if e.contains("Authentication failure") { "Wrong password".to_string() } else { e };
                    self.st = St::Failed(msg, Instant::now());
                }
            }
        }
        // test hook for headless runs (debug builds only): unlock after N seconds
        #[cfg(debug_assertions)]
        if let Some(s) = std::env::var("CRY_LOCK_TEST_UNLOCK_AFTER").ok().and_then(|s| s.parse::<f32>().ok()) {
            if !self.unlock && self.start.elapsed().as_secs_f32() > s {
                self.unlock = true;
                changed = true;
            }
        }
        changed
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut Frame) {
        if self.unlock {
            frame.unlock();
            return;
        }
        let th = style::theme();
        let rect = Rect::from_min_size(Pos2::ZERO, frame.size);
        let fade = (self.start.elapsed().as_secs_f32() / 0.35).min(1.0);
        let mut animating = fade < 1.0;

        // background: blurred wallpaper, darkened
        let id = cry_shell::desktop::ctx_id(ui.ctx());
        if let (Some(img), false) = (&self.wall, self.tex.contains_key(&id)) {
            let t = ui.ctx().load_texture("cry-lock-wall", img.clone(), egui::TextureOptions::LINEAR);
            self.tex.insert(id, t);
        }
        let p = ui.painter().clone();
        p.rect_filled(rect, 0.0, th.bg2);
        if let Some(t) = self.tex.get(&id) {
            let r = cover(rect, t.resolution_vec2());
            p.image(t.id(), r, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
        }
        p.rect_filled(rect, 0.0, Color32::from_black_alpha((100.0 + 50.0 * fade) as u8));

        let white = with_alpha(Color32::WHITE, fade);
        let soft = with_alpha(Color32::from_white_alpha(170), fade);
        let cx = rect.center().x;
        let now = chrono::Local::now();
        let rise = (1.0 - fade) * 18.0;
        let clock_y = rect.height() * 0.30 + rise;
        p.text(Pos2::new(cx, clock_y), Align2::CENTER_CENTER, now.format("%H:%M").to_string(), FontId::proportional((rect.height() * 0.11).clamp(64.0, 140.0)), white);
        p.text(Pos2::new(cx, clock_y + (rect.height() * 0.07).clamp(46.0, 90.0)), Align2::CENTER_CENTER, now.format("%A, %-d %B").to_string(), FontId::proportional(22.0), soft);

        // the password box goes on the output with keyboard focus
        // (on every output until the compositor tells us which one that is)
        if frame.focused {
            self.keys(ui);
        }
        if frame.focused {
            let y = rect.height() * 0.58 + rise;
            // avatar
            let r = 40.0;
            p.circle_filled(Pos2::new(cx, y), r + 3.0, with_alpha(Color32::from_white_alpha(60), fade));
            p.circle_filled(Pos2::new(cx, y), r, with_alpha(th.accent, fade));
            let initial = self.name.chars().next().map(|c| c.to_uppercase().to_string()).unwrap_or_default();
            p.text(Pos2::new(cx, y), Align2::CENTER_CENTER, initial, FontId::proportional(36.0), with_alpha(th.bg2, fade));
            p.text(Pos2::new(cx, y + r + 22.0), Align2::CENTER_CENTER, &self.name, FontId::proportional(19.0), white);

            // password field (shakes on a wrong password)
            let mut dx = 0.0;
            if let St::Failed(_, t) = &self.st {
                let t = t.elapsed().as_secs_f32();
                if t < 0.45 {
                    dx = (t * 55.0).sin() * 12.0 * (1.0 - t / 0.45);
                    animating = true;
                }
            }
            let field = Rect::from_center_size(Pos2::new(cx + dx, y + r + 72.0), Vec2::new(300.0, 46.0));
            let border = match self.st {
                St::Failed(..) => Color32::from_rgb(255, 90, 100),
                St::Checking => th.accent,
                St::Idle => Color32::from_white_alpha(110),
            };
            p.rect_filled(field, 23.0, with_alpha(Color32::from_black_alpha(90), fade));
            p.rect_stroke(field, 23.0, Stroke::new(1.2, with_alpha(border, fade)), egui::StrokeKind::Inside);
            let n = self.pw.chars().count();
            let tsec = ui.input(|i| i.time) as f32;
            if self.st == St::Checking {
                for k in 0..3 {
                    let a = 0.35 + 0.65 * ((tsec * 6.0 - k as f32 * 0.8).sin() * 0.5 + 0.5);
                    p.circle_filled(Pos2::new(field.center().x + (k as f32 - 1.0) * 16.0, field.center().y), 4.5, with_alpha(th.accent, a * fade));
                }
                animating = true;
            } else if n == 0 {
                p.text(field.center(), Align2::CENTER_CENTER, "Password", FontId::proportional(16.0), with_alpha(Color32::from_white_alpha(150), fade));
            } else {
                let shown = n.min(20);
                let gap = 13.0;
                let x0 = field.center().x - (shown as f32 - 1.0) * gap / 2.0;
                for k in 0..shown {
                    p.circle_filled(Pos2::new(x0 + k as f32 * gap, field.center().y), 4.5, white);
                }
            }

            // status line
            let sy = field.bottom() + 24.0;
            let status: Option<(String, Color32)> = match &self.st {
                St::Failed(m, _) => Some((m.clone(), Color32::from_rgb(255, 120, 130))),
                _ if frame.caps_lock => Some(("Caps Lock is on".into(), Color32::from_rgb(255, 200, 90))),
                St::Checking => Some(("Checking…".into(), soft)),
                _ => None,
            };
            if let Some((m, c)) = status {
                p.text(Pos2::new(cx, sy), Align2::CENTER_CENTER, m, FontId::proportional(15.0), with_alpha(c, fade));
            }
            p.text(
                Pos2::new(cx, rect.bottom() - 36.0),
                Align2::CENTER_CENTER,
                "Enter to unlock  ·  Esc to clear",
                FontId::proportional(13.0),
                with_alpha(Color32::from_white_alpha(160), fade),
            );
        }

        // redraw: animations at 60 fps, otherwise when the minute changes
        if animating {
            ui.ctx().request_repaint_after(Duration::from_millis(16));
        } else {
            let secs = 60 - (now.timestamp() % 60) as u64;
            ui.ctx().request_repaint_after(Duration::from_secs(secs.max(1)));
        }
    }
}

/// Read a line from the terminal with echo off.
fn read_password() -> Vec<u8> {
    let mut old: libc::termios = unsafe { std::mem::zeroed() };
    let tty = unsafe { libc::tcgetattr(0, &mut old) } == 0;
    if tty {
        let mut t = old;
        t.c_lflag &= !libc::ECHO;
        unsafe { libc::tcsetattr(0, libc::TCSANOW, &t) };
    }
    let mut line = String::new();
    let _ = std::io::stdin().read_line(&mut line);
    if tty {
        unsafe { libc::tcsetattr(0, libc::TCSANOW, &old) };
    }
    let mut b = line.into_bytes();
    while b.last().is_some_and(|c| *c == b'\n' || *c == b'\r') {
        b.pop();
    }
    b
}

fn main() {
    if std::env::args().any(|a| a == "--check") {
        // try the password path without locking anything
        let (user, _) = who();
        eprintln!("PAM service: {}", pam::service());
        eprint!("password for {user}: ");
        let pw = read_password();
        eprintln!();
        match pam::authenticate(&user, pw) {
            Ok(()) => {
                println!("ok: cry-lock accepts this password");
                return;
            }
            Err(e) => {
                println!("refused: {e}");
                std::process::exit(1);
            }
        }
    }
    if std::env::args().any(|a| a == "-h" || a == "--help") {
        println!(
            "cry-lock — the crywm lock screen\n\nLocks the session until your password is entered.\n  --check   test your password through PAM without locking\nPAM service: {} (create /etc/pam.d/cry-lock to use your own)",
            pam::service()
        );
        return;
    }
    if let Err(e) = cry_shell::run(Lock::new) {
        eprintln!("cry-lock: {e}");
        std::process::exit(1);
    }
}
