//! cry-notify — notification daemon for crywm (org.freedesktop.Notifications).
//! Config: ~/.config/crywm/notify.toml (live reload).
//!
//! Supports replaces_id, expire_timeout (-1 default / 0 never), actions with
//! ActionInvoked, NotificationClosed reasons, urgency, app icons, image-data
//! and image-path, simple body markup, hover-to-pause and do-not-disturb.

use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicU32, Ordering},
        mpsc::{channel, Receiver, Sender},
        Arc,
    },
    time::{Duration, Instant},
};

use cry_common::apps::{mtime, AppConfig, NotifyConfig};
use cry_shell::{
    desktop::{self, IconCache},
    egui::{self, pos2, vec2, Align2, Color32, ColorImage, FontId, Rect, Sense, Stroke, TextureHandle},
    icons::{self, Icon},
    style::{panel, theme},
    Anchor, App, Frame, KeyboardInteractivity, Layer, Outputs, Spec, Waker,
};
use zbus::zvariant::{OwnedValue, Value};

const PATH: &str = "/org/freedesktop/Notifications";
const IFACE: &str = "org.freedesktop.Notifications";

enum Img {
    Name(String),
    Pixels(ColorImage),
}

struct Note {
    id: u32,
    app: String,
    summary: String,
    body: String,
    icon: Option<Img>,
    /// (context id, texture): reloaded if the popup moves to another monitor
    tex: Option<(u64, TextureHandle)>,
    actions: Vec<(String, String)>,
    urgency: u8,
    timeout: Option<Duration>,
    /// time already shown (paused while hovered)
    shown: Duration,
    last_tick: Instant,
    born: Instant,
    closing: Option<Instant>,
}

enum Msg {
    Notify(Note),
    Close(u32),
}

// ───────────────────────────── D-Bus side ─────────────────────────────

struct Server {
    tx: Sender<Msg>,
    waker: Waker,
    next: Arc<AtomicU32>,
}

/// Strip the markup the spec allows (<b>, <i>, <u>, <a>, <img>) and decode entities.
fn strip_markup(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_tag = false;
    for c in s.chars() {
        match c {
            '<' => in_tag = true,
            '>' if in_tag => in_tag = false,
            _ if !in_tag => out.push(c),
            _ => {}
        }
    }
    out.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'").replace("&#39;", "'").replace("&amp;", "&")
}

fn image_data(v: &Value) -> Option<ColorImage> {
    let Value::Structure(st) = v else { return None };
    let f = st.fields();
    if f.len() < 7 {
        return None;
    }
    let int = |v: &Value| -> Option<i32> {
        match v {
            Value::I32(x) => Some(*x),
            _ => None,
        }
    };
    let (w, h, stride) = (int(&f[0])? as usize, int(&f[1])? as usize, int(&f[2])? as usize);
    let alpha = matches!(f[3], Value::Bool(true));
    let channels = int(&f[5])? as usize;
    let bytes: Vec<u8> = match &f[6] {
        Value::Array(a) => a.iter().filter_map(|x| if let Value::U8(b) = x { Some(*b) } else { None }).collect(),
        _ => return None,
    };
    if w == 0 || h == 0 || w > 1024 || h > 1024 || bytes.len() < stride * (h - 1) + w * channels {
        return None;
    }
    let mut rgba = Vec::with_capacity(w * h * 4);
    for y in 0..h {
        for x in 0..w {
            let o = y * stride + x * channels;
            rgba.extend_from_slice(&[bytes[o], bytes[o + 1], bytes[o + 2], if alpha && channels >= 4 { bytes[o + 3] } else { 255 }]);
        }
    }
    Some(ColorImage::from_rgba_unmultiplied([w, h], &rgba))
}

fn image_file(path: &str) -> Option<ColorImage> {
    let p = path.strip_prefix("file://").unwrap_or(path);
    let p = std::path::Path::new(p);
    if !p.is_file() {
        return None;
    }
    desktop::load_icon(p, 96)
}

#[zbus::interface(name = "org.freedesktop.Notifications")]
impl Server {
    #[allow(clippy::too_many_arguments)]
    fn notify(
        &self,
        app_name: String,
        replaces_id: u32,
        app_icon: String,
        summary: String,
        body: String,
        actions: Vec<String>,
        hints: HashMap<String, OwnedValue>,
        expire_timeout: i32,
    ) -> u32 {
        let id = if replaces_id != 0 { replaces_id } else { self.next.fetch_add(1, Ordering::Relaxed) };
        let urgency = hints.get("urgency").and_then(|v| u8::try_from(&**v).ok()).unwrap_or(1);
        let mut icon = None;
        for k in ["image-data", "image_data"] {
            if let Some(v) = hints.get(k) {
                icon = image_data(v).map(Img::Pixels);
            }
        }
        if icon.is_none() {
            if let Some(Value::Str(p)) = hints.get("image-path").or_else(|| hints.get("image_path")).map(|v| &**v) {
                icon = image_file(p.as_str()).map(Img::Pixels).or_else(|| Some(Img::Name(p.to_string())));
            }
        }
        if icon.is_none() {
            if let Some(v) = hints.get("icon_data") {
                icon = image_data(v).map(Img::Pixels);
            }
        }
        if icon.is_none() && !app_icon.is_empty() {
            icon = image_file(&app_icon).map(Img::Pixels).or_else(|| Some(Img::Name(app_icon.clone())));
        }
        let actions = actions.chunks(2).filter(|c| c.len() == 2).map(|c| (c[0].clone(), c[1].clone())).collect();
        let timeout = match expire_timeout {
            0 => None,
            t if t > 0 => Some(Duration::from_millis(t as u64)),
            _ => Some(Duration::ZERO), // server default, filled in on the UI side
        };
        let now = Instant::now();
        let note = Note {
            id,
            app: app_name,
            summary: strip_markup(&summary),
            body: strip_markup(&body),
            icon,
            tex: None,
            actions,
            urgency,
            timeout,
            shown: Duration::ZERO,
            last_tick: now,
            born: now,
            closing: None,
        };
        let _ = self.tx.send(Msg::Notify(note));
        self.waker.wake();
        id
    }

    fn close_notification(&self, id: u32) {
        let _ = self.tx.send(Msg::Close(id));
        self.waker.wake();
    }

    fn get_capabilities(&self) -> Vec<String> {
        ["actions", "body", "body-markup", "icon-static", "persistence"].iter().map(|s| s.to_string()).collect()
    }

    fn get_server_information(&self) -> (String, String, String, String) {
        ("cry-notify".into(), "crywm".into(), env!("CARGO_PKG_VERSION").into(), "1.2".into())
    }
}

// ───────────────────────────── UI side ─────────────────────────────

struct Notify {
    cfg: NotifyConfig,
    cfg_mtime: Option<std::time::SystemTime>,
    rx: Receiver<Msg>,
    conn: zbus::blocking::Connection,
    notes: Vec<Note>,
    icons: IconCache,
    heights: HashMap<u32, f32>,
    last_check: Instant,
    entries: Vec<desktop::Entry>,
}

/// NotificationClosed reasons
const EXPIRED: u32 = 1;
const DISMISSED: u32 = 2;
const CLOSED: u32 = 3;

const PAD: f32 = 14.0;
const SHADOW: f32 = 14.0;

impl Notify {
    fn closed(&self, id: u32, reason: u32) {
        let _ = self.conn.emit_signal(None::<&str>, PATH, IFACE, "NotificationClosed", &(id, reason));
    }
    fn invoke(&self, id: u32, key: &str) {
        let _ = self.conn.emit_signal(None::<&str>, PATH, IFACE, "ActionInvoked", &(id, key));
    }
    fn visible(&self) -> impl Iterator<Item = &Note> {
        let dnd = self.cfg.dnd;
        self.notes.iter().filter(move |n| !dnd || n.urgency >= 2).take(self.cfg.max_visible.max(1))
    }
    fn top(&self) -> bool {
        !self.cfg.position.starts_with("bottom")
    }
    fn total_h(&self) -> f32 {
        let hs: Vec<f32> = self.visible().map(|n| *self.heights.get(&n.id).unwrap_or(&90.0) + 10.0).collect();
        hs.iter().sum::<f32>() + SHADOW * 2.0
    }
}

impl App for Notify {
    fn outputs(&self) -> Outputs {
        Outputs::Active
    }

    fn spec(&self, _: &str) -> Spec {
        let pos = self.cfg.position.as_str();
        let v = if self.top() { Anchor::TOP } else { Anchor::BOTTOM };
        let hz = if pos.ends_with("left") {
            Anchor::LEFT
        } else if pos.ends_with("center") {
            Anchor::empty()
        } else {
            Anchor::RIGHT
        };
        Spec {
            namespace: "cry-notify".into(),
            layer: Layer::Overlay,
            anchor: v | hz,
            size: (self.cfg.width + SHADOW as u32 * 2, self.total_h().ceil() as u32),
            margin: [6, 6, 6, 6],
            keyboard: KeyboardInteractivity::None,
            visible: self.visible().next().is_some(),
            ..Default::default()
        }
    }

    fn poll(&mut self) -> bool {
        let mut changed = false;
        while let Ok(m) = self.rx.try_recv() {
            changed = true;
            match m {
                Msg::Notify(mut n) => {
                    if n.timeout == Some(Duration::ZERO) {
                        n.timeout = if n.urgency >= 2 && self.cfg.critical_sticky { None } else { Some(Duration::from_millis(self.cfg.timeout_ms as u64)) };
                    }
                    if let Some(old) = self.notes.iter_mut().find(|o| o.id == n.id) {
                        n.born = old.born;
                        *old = n;
                    } else {
                        self.notes.insert(0, n);
                    }
                }
                Msg::Close(id) => {
                    if self.notes.iter().any(|n| n.id == id) {
                        self.notes.retain(|n| n.id != id);
                        self.closed(id, CLOSED);
                    }
                }
            }
        }
        if self.last_check.elapsed() > Duration::from_millis(800) {
            self.last_check = Instant::now();
            let m = mtime(&NotifyConfig::path());
            if m != self.cfg_mtime {
                self.cfg_mtime = m;
                self.cfg = NotifyConfig::load();
                changed = true;
            }
        }
        // keep history bounded
        let max = self.cfg.history.max(self.cfg.max_visible);
        while self.notes.len() > max {
            if let Some(n) = self.notes.pop() {
                self.closed(n.id, EXPIRED);
            }
        }
        changed
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut Frame) {
        let t = theme();
        let w = self.cfg.width as f32;
        let full = Rect::from_min_size(pos2(0.0, 0.0), frame.size);
        let now = Instant::now();
        let hover = ui.input(|i| i.pointer.hover_pos());
        let mut y = if self.top() { SHADOW } else { full.max.y - SHADOW };
        let mut inputs = vec![];
        let mut remove: Vec<(u32, u32)> = vec![];
        let mut invoke: Vec<(u32, String)> = vec![];
        let ctx = ui.ctx().clone();
        let dnd = self.cfg.dnd;
        let max = self.cfg.max_visible.max(1);
        let show_icons = self.cfg.show_icons;
        let radius = self.cfg.radius;
        let opacity = self.cfg.opacity;
        let mut shown = 0;
        let at_top = self.top();
        for n in self.notes.iter_mut() {
            if dnd && n.urgency < 2 {
                continue;
            }
            if shown >= max {
                break;
            }
            shown += 1;
            let h = *self.heights.get(&n.id).unwrap_or(&90.0);
            let slide_id = ui.scope_id().with(("slide", n.id));
            let slide = ctx.animate_bool_with_time(slide_id, true, 0.25);
            let fade = n.closing.map(|c| 1.0 - (now.duration_since(c).as_secs_f32() / 0.18).min(1.0)).unwrap_or(1.0);
            let dx = (1.0 - slide) * (w * 0.6) + (1.0 - fade) * 40.0;
            let top = if at_top { y } else { y - h };
            let card = Rect::from_min_size(pos2(SHADOW + dx, top), vec2(w, h));
            inputs.push(card);
            let hovered = hover.is_some_and(|p| card.contains(p));
            // timer (paused while hovered)
            let dt = now.duration_since(n.last_tick);
            n.last_tick = now;
            if !hovered && n.closing.is_none() {
                n.shown += dt;
            }
            if let Some(to) = n.timeout {
                if n.shown >= to && n.closing.is_none() {
                    n.closing = Some(now);
                }
            }
            if n.closing.is_some_and(|c| now.duration_since(c) > Duration::from_millis(180)) {
                remove.push((n.id, EXPIRED));
            }

            let p = ui.painter().clone();
            panel(&p, card, radius, opacity * fade);
            if n.urgency >= 2 {
                p.rect_stroke(card, radius, Stroke::new(1.5, Color32::from_rgb(255, 90, 100)), egui::StrokeKind::Inside);
            }
            // icon
            let mut x = card.min.x + PAD;
            if show_icons {
                let cid = desktop::ctx_id(&ctx);
                if n.tex.as_ref().is_none_or(|(c, _)| *c != cid) {
                    n.tex = match &n.icon {
                        Some(Img::Pixels(img)) => Some(ctx.load_texture(format!("n{}", n.id), img.clone(), Default::default())),
                        Some(Img::Name(name)) => self.icons.get(&ctx, name, 96),
                        None => self.icons.get(&ctx, &desktop::icon_for_app(&self.entries, &n.app), 96),
                    }
                    .map(|t| (cid, t));
                }
                let ir = Rect::from_min_size(pos2(x, card.min.y + PAD), vec2(44.0, 44.0));
                match &n.tex {
                    Some((_, tex)) => {
                        p.image(tex.id(), ir, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE.gamma_multiply(fade));
                    }
                    None => desktop::letter_tile(&p, ir, if n.app.is_empty() { &n.summary } else { &n.app }),
                }
                x += 44.0 + 12.0;
            }
            let tw = card.max.x - PAD - x;
            let mut ty = card.min.y + PAD - 1.0;
            // app name + age
            let age = n.born.elapsed().as_secs();
            let age = if age < 60 { "now".to_string() } else { format!("{}m", age / 60) };
            p.text(pos2(x, ty), Align2::LEFT_TOP, n.app.to_uppercase(), FontId::proportional(10.5), t.dim);
            p.text(pos2(card.max.x - PAD - 18.0, ty), Align2::RIGHT_TOP, age, FontId::proportional(10.5), t.dim);
            ty += 16.0;
            let sg = p.layout(n.summary.clone(), FontId::proportional(15.0), t.fg, tw);
            let sh = sg.size().y;
            p.galley(pos2(x, ty), sg, t.fg);
            ty += sh + 3.0;
            if !n.body.is_empty() {
                let mut job = egui::text::LayoutJob::simple(n.body.clone(), FontId::proportional(13.0), t.fg.gamma_multiply(0.78), tw);
                job.wrap.max_rows = 5;
                let bg = p.layout_job(job);
                let bh = bg.size().y;
                p.galley(pos2(x, ty), bg, t.fg);
                ty += bh + 2.0;
            }
            // actions
            let visible_actions: Vec<&(String, String)> = n.actions.iter().filter(|(k, _)| k != "default").collect();
            if !visible_actions.is_empty() {
                ty += 8.0;
                let bw = ((card.max.x - PAD - x) - (visible_actions.len() - 1) as f32 * 8.0) / visible_actions.len() as f32;
                for (i, (key, label)) in visible_actions.iter().enumerate() {
                    let r = Rect::from_min_size(pos2(x + i as f32 * (bw + 8.0), ty), vec2(bw, 28.0));
                    let resp = ui.interact(r, ui.scope_id().with(n.id as u64 * 1000 + i as u64), Sense::click());
                    p.rect_filled(r, 8.0, if resp.hovered() { t.accent.gamma_multiply(0.35) } else { Color32::from_white_alpha(14) });
                    p.text(r.center(), Align2::CENTER_CENTER, label, FontId::proportional(13.0), t.fg);
                    if resp.clicked() {
                        invoke.push((n.id, key.clone()));
                    }
                }
                ty += 28.0;
            }
            let content_h = (ty - card.min.y + PAD).max(if show_icons { 44.0 + PAD * 2.0 } else { 0.0 });
            // remaining-time line
            if let Some(to) = n.timeout {
                if !to.is_zero() {
                    let left = 1.0 - (n.shown.as_secs_f32() / to.as_secs_f32()).min(1.0);
                    let lr = Rect::from_min_size(pos2(card.min.x + radius, card.max.y - 3.0), vec2((w - radius * 2.0) * left, 2.0));
                    p.rect_filled(lr, 1.0, t.accent.lerp_to_gamma(t.accent2, 1.0 - left).gamma_multiply(0.8));
                }
            }
            // close button
            if hovered {
                let cr = Rect::from_center_size(pos2(card.max.x - PAD - 6.0, card.min.y + PAD + 6.0), vec2(14.0, 14.0));
                let resp = ui.interact(cr.expand(4.0), ui.scope_id().with(n.id as u64 ^ 0xdead), Sense::click());
                icons::draw(&p, cr, Icon::Close, if resp.hovered() { Color32::WHITE } else { t.dim });
                if resp.clicked() {
                    remove.push((n.id, DISMISSED));
                }
            }
            // click on the card = default action + dismiss
            let resp = ui.interact(card, ui.scope_id().with(n.id as u64 ^ 0xbeef), Sense::click());
            if resp.clicked() && !remove.iter().any(|(i, _)| *i == n.id) && invoke.iter().all(|(i, _)| *i != n.id) {
                if n.actions.iter().any(|(k, _)| k == "default") {
                    invoke.push((n.id, "default".into()));
                } else {
                    remove.push((n.id, DISMISSED));
                }
            }
            if resp.secondary_clicked() {
                remove.push((n.id, DISMISSED));
            }
            if (content_h - h).abs() > 0.5 {
                self.heights.insert(n.id, content_h);
                ctx.request_repaint();
            }
            y = if at_top { y + h + 10.0 } else { y - h - 10.0 };
        }
        for (id, key) in invoke {
            self.invoke(id, &key);
            remove.push((id, DISMISSED));
        }
        for (id, reason) in remove {
            if self.notes.iter().any(|n| n.id == id) {
                self.notes.retain(|n| n.id != id);
                self.heights.remove(&id);
                self.closed(id, reason);
            }
        }
        frame.input_rects(inputs);
        if self.visible().next().is_some() {
            // smooth countdown line; cheap since only this small surface redraws
            ctx.request_repaint_after(Duration::from_millis(50));
        }
    }
}

/// `cry-notify send [-a app] [-u low|normal|critical] [-t ms] [-i icon] [-r id] [-A key=label]... summary [body]`
fn send(args: &[String]) -> zbus::Result<u32> {
    let mut wait = false;
    let mut app = "cry-notify".to_string();
    let mut urgency: u8 = 1;
    let mut timeout: i32 = -1;
    let mut icon = String::new();
    let mut replaces: u32 = 0;
    let mut actions: Vec<String> = vec![];
    let mut pos: Vec<String> = vec![];
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "-a" => app = it.next().cloned().unwrap_or_default(),
            "-w" | "--wait" => wait = true,
            "-u" => {
                urgency = match it.next().map(String::as_str) {
                    Some("low") => 0,
                    Some("critical") => 2,
                    _ => 1,
                }
            }
            "-t" => timeout = it.next().and_then(|v| v.parse().ok()).unwrap_or(-1),
            "-i" => icon = it.next().cloned().unwrap_or_default(),
            "-r" => replaces = it.next().and_then(|v| v.parse().ok()).unwrap_or(0),
            "-A" => {
                if let Some((k, l)) = it.next().and_then(|v| v.split_once('=')) {
                    actions.push(k.into());
                    actions.push(l.into());
                }
            }
            _ => pos.push(a.clone()),
        }
    }
    let summary = pos.first().cloned().unwrap_or_default();
    let body = pos.get(1).cloned().unwrap_or_default();
    let conn = zbus::blocking::Connection::session()?;
    let mut hints: HashMap<&str, Value> = HashMap::new();
    hints.insert("urgency", Value::U8(urgency));
    // listen before sending so a quick click isn't missed
    let signals = if wait {
        let rule = zbus::MatchRule::builder().msg_type(zbus::message::Type::Signal).interface(IFACE)?.path(PATH)?.build();
        Some(zbus::blocking::MessageIterator::for_match_rule(rule, &conn, Some(16))?)
    } else {
        None
    };
    let reply = conn.call_method(Some(IFACE), PATH, Some(IFACE), "Notify", &(app, replaces, icon, summary, body, actions, hints, timeout))?;
    let id = reply.body().deserialize::<u32>()?;
    if let Some(signals) = signals {
        // -w: print the clicked action's key (nothing if dismissed) and exit
        for m in signals {
            let m = m?;
            let h = m.header();
            match h.member().map(|n| n.as_str()) {
                Some("ActionInvoked") => {
                    if let Ok((nid, key)) = m.body().deserialize::<(u32, String)>() {
                        if nid == id {
                            println!("{key}");
                            std::process::exit(0);
                        }
                    }
                }
                Some("NotificationClosed") => {
                    if let Ok((nid, _)) = m.body().deserialize::<(u32, u32)>() {
                        if nid == id {
                            std::process::exit(0);
                        }
                    }
                }
                _ => {}
            }
        }
    }
    Ok(id)
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("send") {
        match send(&args[1..]) {
            Ok(id) => println!("{id}"),
            Err(e) => {
                eprintln!("cry-notify send: {e}");
                std::process::exit(1);
            }
        }
        return;
    }
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!("cry-notify — notification daemon. Config: {}", NotifyConfig::path().display());
        println!("  cry-notify send [-a app] [-u low|normal|critical] [-t ms] [-i icon] [-r id] [-A key=label] [-w] summary [body]");
        println!("  -w waits and prints the key of the clicked action");
        return;
    }
    let res = cry_shell::run(|waker| {
        let (tx, rx) = channel();
        let server = Server { tx, waker, next: Arc::new(AtomicU32::new(1)) };
        let conn = (|| -> zbus::Result<zbus::blocking::Connection> {
            let conn = zbus::blocking::connection::Builder::session()?.serve_at(PATH, server)?.build()?;
            use zbus::fdo::RequestNameFlags as F;
            let reply = conn.request_name_with_flags(IFACE, F::ReplaceExisting | F::DoNotQueue)?;
            eprintln!("cry-notify: owning {IFACE} ({reply:?})");
            Ok(conn)
        })();
        let conn = match conn {
            Ok(c) => c,
            Err(e) => {
                eprintln!("cry-notify: D-Bus: {e} (is another notification daemon like mako running?)");
                std::process::exit(1);
            }
        };
        Notify {
            cfg: NotifyConfig::load(),
            cfg_mtime: mtime(&NotifyConfig::path()),
            rx,
            conn,
            notes: vec![],
            icons: IconCache::default(),
            heights: HashMap::new(),
            last_check: Instant::now(),
            entries: desktop::entries(),
        }
    });
    if let Err(e) = res {
        eprintln!("cry-notify: {e}");
        std::process::exit(1);
    }
}
