//! cry-bar — the crywm panel. Config: ~/.config/crywm/bar.toml (live reload).

mod plugins;
mod sound;
mod tray;
mod wifi;

use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use chrono::{Datelike, Local, NaiveDate};
use cry_common::{
    apps::{mtime, AppConfig, BarConfig, NotifyConfig},
    ipc::{Client, Event, Request, State},
    sys,
};
use cry_shell::{
    egui::{self, pos2, vec2, Align, Align2, Color32, FontId, Rect, Sense, Stroke, UiBuilder},
    icons::{self, Icon},
    style::{panel, theme},
    Anchor, App, Frame, KeyboardInteractivity, Layer, Outputs, Spec, Waker,
};

#[derive(Default, Clone)]
struct Stats {
    cpu: f32,
    mem: (f32, f32, f32),
    temp: Option<f32>,
    battery: Option<sys::Battery>,
    net: sys::Net,
    volume: Option<sys::Volume>,
    brightness: Option<f32>,
}

struct Bar {
    cfg: BarConfig,
    cfg_mtime: Option<std::time::SystemTime>,
    notify_dnd: bool,
    state: Arc<Mutex<State>>,
    stats: Arc<Mutex<Stats>>,
    last_check: Instant,
    center_w: f32,
    /// how wide the centre group may be without touching the sides
    center_room: f32,
    calendar: Option<NaiveDate>,
    waker: Waker,
    wifi: wifi::Shared,
    wifi_open: bool,
    /// the network row that's expanded (password / disconnect / forget)
    wifi_sel: Option<String>,
    wifi_pw: String,
    wifi_rescanned: bool,
    wifi_seen: u64,
    wifi_force_pw: bool,
    tray: tray::Shared,
    tray_conn: Option<zbus::blocking::Connection>,
    /// open tray menu: (output, item key, x of the icon, menu once loaded)
    tray_menu: Option<TrayMenu>,
    tray_tex: std::collections::HashMap<(u64, String, u64), egui::TextureHandle>,
    icon_cache: cry_shell::desktop::IconCache,
    rec_since: Option<Instant>,
    tray_test_done: bool,
    /// the sound panel (click the volume pill)
    sound_open: Arc<std::sync::atomic::AtomicBool>,
    sound: sound::Shared,
    sound_pressed: bool,
    plugins: plugins::Shared,
}

struct TrayMenu {
    output: String,
    key: String,
    bus: String,
    path: String,
    x: f32,
    root: Arc<Mutex<Option<tray::MenuNode>>>,
    open_sub: Option<i32>,
}

fn collect(stats: Arc<Mutex<Stats>>, waker: Waker) {
    std::thread::spawn(move || {
        let mut cpu = sys::CpuMeter::default();
        cpu.sample();
        let mut n = 0u32;
        loop {
            // cheap /proc + /sys readings first, published right away
            {
                let mut s = stats.lock().unwrap();
                s.cpu = cpu.sample();
                s.mem = sys::memory();
                s.temp = sys::temperature();
                s.battery = sys::battery();
                s.brightness = sys::brightness();
            }
            waker.wake();
            // then the ones that shell out
            let vol = sys::volume();
            stats.lock().unwrap().volume = vol;
            if n % 5 == 0 {
                let net = sys::network();
                stats.lock().unwrap().net = net;
            }
            n += 1;
            waker.wake();
            std::thread::sleep(Duration::from_secs(2));
        }
    });
}

impl Bar {
    fn new(waker: Waker) -> Bar {
        let state = Arc::new(Mutex::new(State::default()));
        let stats = Arc::new(Mutex::new(Stats::default()));
        {
            let state = state.clone();
            let waker = waker.clone();
            Client::subscribe(move |ev| match ev {
                Event::State(s) => {
                    *state.lock().unwrap() = s;
                    waker.wake();
                }
                Event::Osd { .. } | Event::Reload => waker.wake(),
                _ => {}
            });
        }
        collect(stats.clone(), waker.clone());
        // CRY_BAR_OPEN=wifi starts with the Wi-Fi list open (for screenshots / testing)
        let open_wifi = std::env::var("CRY_BAR_OPEN").is_ok_and(|v| v == "wifi");
        let wifi: wifi::Shared = Default::default();
        let tray: tray::Shared = Default::default();
        let waker_tray = waker.clone();
        let plugins = plugins::start(waker.clone());
        if open_wifi {
            wifi::refresh(&wifi, &waker, false);
        }
        // CRY_BAR_OPEN=sound starts with the sound panel open
        let sound_open = Arc::new(std::sync::atomic::AtomicBool::new(std::env::var("CRY_BAR_OPEN").is_ok_and(|v| v == "sound")));
        let sound = sound::start(sound_open.clone(), waker.clone());
        Bar {
            cfg: BarConfig::load(),
            cfg_mtime: mtime(&BarConfig::path()),
            notify_dnd: NotifyConfig::load().dnd,
            state,
            stats,
            last_check: Instant::now(),
            center_w: 0.0,
            center_room: f32::INFINITY,
            calendar: None,
            waker,
            wifi,
            wifi_open: open_wifi,
            wifi_sel: None,
            wifi_pw: String::new(),
            wifi_rescanned: false,
            wifi_seen: 0,
            wifi_force_pw: false,
            tray_conn: if std::env::var("CRY_BAR_NO_TRAY").is_ok() { None } else { tray::start(tray.clone(), waker_tray) },
            tray,
            tray_menu: None,
            tray_tex: Default::default(),
            icon_cache: Default::default(),
            rec_since: None,
            tray_test_done: false,
            sound_open,
            sound,
            sound_pressed: false,
            plugins,
        }
    }

    fn top(&self) -> bool {
        self.cfg.position != "bottom"
    }

    /// Run a quick stat refresh after we changed something (volume/brightness).
    fn refresh_soon(&self) {
        let stats = self.stats.clone();
        let w = self.waker.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(60));
            let mut s = stats.lock().unwrap();
            s.volume = sys::volume();
            s.brightness = sys::brightness();
            drop(s);
            w.wake();
        });
    }

    fn refresh_net(&self) {
        let stats = self.stats.clone();
        let w = self.waker.clone();
        std::thread::spawn(move || {
            let n = sys::network();
            stats.lock().unwrap().net = n;
            w.wake();
        });
    }

    fn sound_is_open(&self) -> bool {
        self.sound_open.load(std::sync::atomic::Ordering::Relaxed)
    }

    fn close_wifi(&mut self) {
        self.sound_open.store(false, std::sync::atomic::Ordering::Relaxed);
        self.wifi_open = false;
        self.wifi_sel = None;
        self.tray_menu = None;
        let mut b = std::mem::take(&mut self.wifi_pw).into_bytes();
        b.iter_mut().for_each(|x| *x = 0);
    }
}

const CAL_H: f32 = 270.0;
const TRAY_H: f32 = 460.0;
const TRAY_W: f32 = 250.0;
const WIFI_H: f32 = 430.0;
const WIFI_W: f32 = 340.0;
const SOUND_W: f32 = 340.0;
const SOUND_H: f32 = 400.0;

impl App for Bar {
    fn outputs(&self) -> Outputs {
        Outputs::All
    }

    fn spec(&self, _output: &str) -> Spec {
        let c = &self.cfg;
        let m = if c.floating { c.margin } else { 0 };
        let h = c.height as i32;
        let extra = if self.wifi_open {
            WIFI_H as i32
        } else if self.sound_is_open() {
            SOUND_H as i32
        } else if self.calendar.is_some() {
            CAL_H as i32
        } else if self.tray_menu.is_some() {
            TRAY_H as i32
        } else {
            0
        };
        let (anchor, margin) = if self.top() {
            (Anchor::TOP | Anchor::LEFT | Anchor::RIGHT, [m, m, 0, m])
        } else {
            (Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT, [0, m, m, m])
        };
        Spec {
            namespace: "cry-bar".into(),
            layer: Layer::Top,
            anchor,
            size: (0, (h + extra) as u32),
            exclusive_zone: h,
            margin,
            // typing a Wi-Fi password needs the keyboard
            keyboard: if self.wifi_open && self.wifi_sel.is_some() { KeyboardInteractivity::Exclusive } else { KeyboardInteractivity::None },
            ..Default::default()
        }
    }

    fn poll(&mut self) -> bool {
        if self.last_check.elapsed() > Duration::from_millis(700) {
            self.last_check = Instant::now();
            let m = mtime(&BarConfig::path());
            if m != self.cfg_mtime {
                self.cfg_mtime = m;
                self.cfg = BarConfig::load();
            }
            self.notify_dnd = NotifyConfig::load().dnd;
        }
        // test hook: CRY_BAR_OPEN=tray opens the first tray item's menu
        if self.tray_menu.is_none() && std::env::var("CRY_BAR_OPEN").is_ok_and(|v| v == "tray") && !self.tray_test_done {
            let first = self.tray.lock().unwrap().items.first().cloned();
            if let (Some(it), Some(conn)) = (first, self.tray_conn.clone()) {
                if let Some(menu) = it.menu.clone() {
                    self.tray_test_done = true;
                    self.open_tray_menu(&conn, &it, menu, 1000.0, "");
                    return true;
                }
            }
        }
        let changed = self.wifi.lock().unwrap().changed;
        if changed != self.wifi_seen {
            self.wifi_seen = changed;
            self.refresh_net();
        }
        true
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut Frame) {
        let ctx = ui.ctx().clone();
        let fs = self.cfg.font_size;
        ui.style_mut().text_styles.insert(egui::TextStyle::Body, egui::FontId::proportional(fs));
        let t = theme();
        let h = self.cfg.height as f32;
        let full = Rect::from_min_size(pos2(0.0, 0.0), frame.size);
        let bar = if self.top() {
            Rect::from_min_size(full.min, vec2(full.width(), h))
        } else {
            Rect::from_min_size(pos2(0.0, full.max.y - h), vec2(full.width(), h))
        };
        let mut inputs = vec![bar];

        {
            let radius = if self.cfg.floating { self.cfg.radius } else { 0.0 };
            panel(ui.painter(), bar.shrink(if self.cfg.floating { 1.0 } else { 0.0 }), radius, self.cfg.opacity);
            if self.cfg.accent_line {
                let y = if self.top() { bar.max.y - 1.5 } else { bar.min.y + 1.5 };
                let x0 = bar.min.x + radius;
                let x1 = bar.max.x - radius;
                let n = 48;
                for i in 0..n {
                    let a = i as f32 / n as f32;
                    let b = (i + 1) as f32 / n as f32;
                    ui.painter().line_segment(
                        [pos2(x0 + (x1 - x0) * a, y), pos2(x0 + (x1 - x0) * b, y)],
                        Stroke::new(2.0, t.accent.lerp_to_gamma(t.accent2, a)),
                    );
                }
            }
            let inner = bar.shrink2(vec2(10.0, 4.0));

            let left = self.cfg.left.clone();
            let center = self.cfg.center.clone();
            let mut right = self.cfg.right.clone();
            right.reverse();
            let listed = |m: &str| self.cfg.left.iter().chain(&self.cfg.center).chain(&self.cfg.right).any(|x| x == m);
            if !listed("tray") {
                right.push("tray".into());
            }
            if !listed("recording") {
                right.push("recording".into());
            }
            // bar modules from the plugin store (put "plugin:<id>" in a list to place one)
            for (id, _) in &self.plugins.lock().unwrap().mods {
                let n = format!("plugin:{id}");
                if !listed(&n) {
                    right.push(n);
                }
            }

            let left_end = ui
                .scope_builder(UiBuilder::new().max_rect(inner).layout(egui::Layout::left_to_right(Align::Center)), |ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    for m in &left {
                        self.module(ui, m, frame);
                    }
                    ui.min_rect().max.x
                })
                .inner;
            let right_start = ui
                .scope_builder(UiBuilder::new().max_rect(inner).layout(egui::Layout::right_to_left(Align::Center)), |ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    for m in &right {
                        self.module(ui, m, frame);
                    }
                    ui.min_rect().min.x
                })
                .inner;
            let half = (inner.center().x - left_end.max(inner.min.x)).min(right_start.min(inner.max.x) - inner.center().x) - 16.0;
            self.center_room = (half * 2.0).max(0.0);
            let cw = self.center_w;
            let crect = Rect::from_center_size(inner.center(), vec2(cw.max(1.0), inner.height()));
            let r = ui.scope_builder(UiBuilder::new().max_rect(crect.expand2(vec2(400.0, 0.0))).layout(egui::Layout::left_to_right(Align::Center)), |ui| {
                // shift so the group is centered (width measured last frame)
                ui.add_space((crect.min.x - ui.max_rect().min.x).max(0.0));
                let start = ui.cursor().min.x;
                ui.spacing_mut().item_spacing.x = 4.0;
                for m in &center {
                    self.module(ui, m, frame);
                }
                ui.min_rect().max.x - start
            });
            if (r.inner - self.center_w).abs() > 0.5 {
                self.center_w = r.inner;
                ctx.request_repaint();
            }

            if self.wifi_open {
                let x = if self.cfg.right.contains(&"network".to_string()) {
                    bar.max.x - WIFI_W - 10.0
                } else if self.cfg.left.contains(&"network".to_string()) {
                    bar.min.x + 10.0
                } else {
                    bar.center().x - WIFI_W / 2.0
                };
                let y = if self.top() { bar.max.y + 8.0 } else { bar.min.y - WIFI_H };
                let rect = Rect::from_min_size(pos2(x.max(0.0), y), vec2(WIFI_W, WIFI_H - 10.0));
                inputs.push(rect);
                self.draw_wifi(ui, rect);
            } else if self.sound_is_open() {
                let side = |m: &str| self.cfg.right.iter().any(|x| x == m);
                let x = if side("volume") || !self.cfg.left.iter().any(|x| x == "volume") { bar.max.x - SOUND_W - 10.0 } else { bar.min.x + 10.0 };
                let y = if self.top() { bar.max.y + 8.0 } else { bar.min.y - SOUND_H };
                let rect = Rect::from_min_size(pos2(x.max(0.0), y), vec2(SOUND_W, SOUND_H - 10.0));
                inputs.push(rect);
                self.draw_sound(ui, rect);
            } else if self.tray_menu.as_ref().is_some_and(|m| m.output == frame.output || m.output.is_empty()) {
                if let Some(m) = &mut self.tray_menu {
                    m.output = frame.output.clone();
                }
                let x = self.tray_menu.as_ref().unwrap().x;
                let y = if self.top() { bar.max.y + 8.0 } else { bar.min.y - TRAY_H };
                let h = self.tray_menu_height();
                let rect = Rect::from_min_size(pos2((x - TRAY_W / 2.0).clamp(4.0, bar.max.x - TRAY_W - 4.0), y), vec2(TRAY_W, h));
                inputs.push(rect);
                self.draw_tray_menu(ui, rect);
            } else if let Some(month) = self.calendar {
                let x = if self.cfg.right.contains(&"clock".to_string()) { bar.max.x - 300.0 } else { bar.center().x - 150.0 };
                let y = if self.top() { bar.max.y + 8.0 } else { bar.min.y - CAL_H };
                let rect = Rect::from_min_size(pos2(x.max(0.0), y), vec2(290.0, CAL_H - 10.0));
                inputs.push(rect);
                self.draw_calendar(ui, rect, month);
            }
        }
        frame.input_rects(inputs);
        // the clock ticks
        let now = Local::now();
        let ms = 1000 - now.timestamp_subsec_millis().min(999);
        ctx.request_repaint_after(Duration::from_millis(ms as u64 + 5));
    }
}

/// A rounded hover-highlight button with an optional icon and text.
fn pill(ui: &mut egui::Ui, icon: Option<Icon>, text: &str, color: Color32, active: bool) -> egui::Response {
    let t = theme();
    let font = FontId::proportional(ui.style().text_styles[&egui::TextStyle::Body].size);
    let galley = ui.painter().layout_no_wrap(text.to_string(), font, color);
    let ih = ui.available_height().min(30.0);
    let icon_w = if icon.is_some() { ih * 0.62 } else { 0.0 };
    let gap = if icon.is_some() && !text.is_empty() { 6.0 } else { 0.0 };
    let w = 10.0 + icon_w + gap + galley.size().x + 10.0;
    let (rect, resp) = ui.allocate_exact_size(vec2(w, ih), Sense::click());
    let p = ui.painter();
    if active {
        p.rect_filled(rect, rect.height() / 2.0, t.accent.gamma_multiply(0.18));
    } else if resp.hovered() {
        p.rect_filled(rect, rect.height() / 2.0, Color32::from_white_alpha(16));
    }
    let mut x = rect.min.x + 10.0;
    if let Some(i) = icon {
        let r = Rect::from_center_size(pos2(x + icon_w / 2.0, rect.center().y), vec2(icon_w, icon_w));
        icons::draw(p, r, i, if active { t.accent } else { color });
        x += icon_w + gap;
    }
    p.galley(pos2(x, rect.center().y - galley.size().y / 2.0), galley, color);
    resp
}

fn roman(n: usize) -> &'static str {
    ["I", "II", "III", "IV", "V", "VI", "VII", "VIII", "IX"].get(n.wrapping_sub(1)).copied().unwrap_or("?")
}

/// strftime subset without pulling in locale machinery.
fn fmt_time(f: &str) -> String {
    Local::now().format(f).to_string()
}

impl Bar {
    fn module(&mut self, ui: &mut egui::Ui, name: &str, frame: &mut Frame) {
        let t = theme();
        let fg = t.fg;
        let dim = t.dim;
        let icons_on = self.cfg.icons;
        let ic = |i: Icon| icons_on.then_some(i);
        let st = self.stats.lock().unwrap().clone();
        match name {
            "launcher" => {
                let r = icons::button(ui, Icon::Grid, ui.available_height() * 0.52, t.accent);
                if r.clicked() {
                    Client::action("launcher");
                }
            }
            "workspaces" => self.workspaces(ui, &frame.output),
            "layout" => {
                let layout = self.state.lock().unwrap().layout.clone();
                let name: &'static str = match layout.as_str() {
                    "monocle" => "monocle",
                    "grid" => "grid",
                    "dwindle" => "dwindle",
                    "center" => "center",
                    "float" => "float",
                    _ => "tile",
                };
                let r = pill(ui, Some(Icon::Layout(name)), "", dim, false).on_hover_text(name);
                if r.clicked() {
                    Client::action("layout cycle");
                }
                if r.secondary_clicked() {
                    Client::action("layout tile");
                }
            }
            "title" => {
                let s = self.state.lock().unwrap();
                if let Some(w) = s.focused_window() {
                    let app = w.app_id.rsplit('.').next().unwrap_or("").to_string();
                    // "puddle puddle": say it once
                    let mut title = if w.title.trim().eq_ignore_ascii_case(&app) { String::new() } else { w.title.clone() };
                    drop(s);
                    let font = egui::TextStyle::Body.resolve(ui.style());
                    let width = |s: &str| ui.painter().layout_no_wrap(s.to_string(), font.clone(), fg).size().x;
                    let app_w = if app.is_empty() { 0.0 } else { width(&app) + 4.0 };
                    let room = (self.center_room - app_w).min(560.0);
                    // shorten to what fits between the left and right modules
                    if width(&title) > room {
                        let mut chars: Vec<char> = title.chars().collect();
                        while !chars.is_empty() && width(&(chars.iter().collect::<String>() + "…")) > room {
                            let cut = (chars.len() / 8).max(1);
                            chars.truncate(chars.len() - cut);
                        }
                        title = if chars.is_empty() { String::new() } else { chars.into_iter().collect::<String>().trim_end().to_string() + "…" };
                    }
                    if !app.is_empty() && app_w <= self.center_room {
                        ui.label(egui::RichText::new(app).color(t.accent).strong());
                    }
                    if !title.is_empty() {
                        ui.label(egui::RichText::new(title).color(fg));
                    }
                }
            }
            n if n.starts_with("plugin:") => {
                let id = &n["plugin:".len()..];
                let o = self.plugins.lock().unwrap().mods.iter().find(|(i, _)| i == id).map(|(_, o)| o.clone());
                if let Some(o) = o {
                    if !o.text.is_empty() {
                        let tip = if o.tip.is_empty() { o.name.clone() } else { format!("{}\n{}", o.name, o.tip) };
                        let r = pill(ui, None, &o.text, fg, false).on_hover_text(tip);
                        if r.clicked() {
                            plugins::click(&self.plugins, id, &o.click);
                        }
                    }
                }
            }
            "clock" => {
                let open = self.calendar.is_some();
                let r = pill(ui, None, &fmt_time(&self.cfg.clock_format), fg, open);
                if r.clicked() {
                    self.calendar = if open { None } else { Some(Local::now().date_naive().with_day(1).unwrap()) };
                    self.close_wifi();
                }
            }
            "date" => {
                pill(ui, None, &fmt_time(&self.cfg.date_format), dim, false);
            }
            "cpu" => {
                let c = if st.cpu > 0.85 { Color32::from_rgb(255, 110, 110) } else { fg };
                pill(ui, ic(Icon::Cpu), &format!("{:.0}%", st.cpu * 100.0), c, false);
            }
            "memory" => {
                pill(ui, ic(Icon::Memory), &format!("{:.1}G", st.mem.1), fg, false)
                    .on_hover_text(format!("{:.0}% of {:.1} GiB", st.mem.0 * 100.0, st.mem.2));
            }
            "temperature" => {
                if let Some(tc) = st.temp {
                    let c = if tc > 85.0 { Color32::from_rgb(255, 110, 110) } else { fg };
                    pill(ui, ic(Icon::Temp), &format!("{tc:.0}°"), c, false);
                }
            }
            "network" => {
                let (icon, text) = match st.net.kind.as_str() {
                    "wifi" => (Icon::Wifi(Some(st.net.signal)), st.net.name.clone()),
                    "ethernet" => (Icon::Ethernet, "wired".to_string()),
                    _ => (Icon::Wifi(None), "offline".to_string()),
                };
                let short: String = if text.chars().count() > 14 { text.chars().take(13).collect::<String>() + "…" } else { text };
                let r = pill(ui, Some(icon), &short, if st.net.kind.is_empty() { dim } else { fg }, self.wifi_open);
                if r.clicked() {
                    if self.wifi_open {
                        self.close_wifi();
                    } else if cry_common::which("nmcli") {
                        self.wifi_open = true;
                        self.calendar = None;
                        self.wifi_rescanned = false;
                        self.wifi.lock().unwrap().msg = None;
                        wifi::refresh(&self.wifi, &self.waker, false);
                    } else if cry_common::which("nm-connection-editor") {
                        cry_shell::desktop::spawn("nm-connection-editor");
                    }
                }
            }
            "volume" => {
                if let Some(v) = &st.volume {
                    let text = if v.muted { "muted".to_string() } else { format!("{:.0}%", v.level * 100.0) };
                    let open = self.sound_is_open();
                    let r = pill(ui, Some(Icon::Volume(v.level, v.muted)), &text, if v.muted { dim } else { fg }, open);
                    if r.clicked() {
                        // click: the sound panel; middle-click: mute
                        self.close_wifi();
                        self.calendar = None;
                        self.sound_open.store(!open, std::sync::atomic::Ordering::Relaxed);
                    }
                    if r.middle_clicked() {
                        sys::set_volume("mute", false);
                        self.refresh_soon();
                    }
                    if r.secondary_clicked() && cry_common::which("pavucontrol") {
                        cry_shell::desktop::spawn("pavucontrol");
                    }
                    let scroll = if r.hovered() { cry_shell::wheel(ui) } else { 0.0 };
                    if scroll != 0.0 {
                        sys::set_volume(if scroll > 0.0 { "+2" } else { "-2" }, false);
                        self.refresh_soon();
                    }
                }
            }
            "brightness" => {
                if let Some(b) = st.brightness {
                    let r = pill(ui, Some(Icon::Brightness), &format!("{:.0}%", b * 100.0), fg, false);
                    let scroll = if r.hovered() { cry_shell::wheel(ui) } else { 0.0 };
                    if scroll != 0.0 {
                        sys::set_brightness(if scroll > 0.0 { "+3" } else { "-3" });
                        self.refresh_soon();
                    }
                }
            }
            "battery" => {
                if let Some(b) = &st.battery {
                    let c = if b.level < 0.15 && !b.charging { Color32::from_rgb(255, 110, 110) } else { fg };
                    pill(ui, Some(Icon::Battery(b.level, b.charging)), &format!("{:.0}%", b.level * 100.0), c, false)
                        .on_hover_text(if b.full { "full" } else if b.charging { "charging" } else { "on battery" });
                }
            }
            "notifications" => {
                let r = icons::button(ui, Icon::Bell(self.notify_dnd), ui.available_height() * 0.5, if self.notify_dnd { dim } else { fg });
                if r.clicked() {
                    let mut n = NotifyConfig::load();
                    n.dnd = !n.dnd;
                    let _ = n.save();
                    self.notify_dnd = n.dnd;
                }
            }
            "power" => {
                let r = icons::button(ui, Icon::Power, ui.available_height() * 0.5, Color32::from_rgb(255, 120, 130));
                if r.clicked() {
                    Client::action("power");
                }
            }
            "spacer" => {
                ui.add_space(16.0);
            }
            "recording" => {
                let on = self.state.lock().unwrap().recording;
                if !on {
                    self.rec_since = None;
                    return;
                }
                let since = *self.rec_since.get_or_insert_with(Instant::now);
                let secs = since.elapsed().as_secs();
                let red = Color32::from_rgb(255, 75, 95);
                let (rect, r) = ui.allocate_exact_size(vec2(78.0, ui.available_height().min(30.0)), Sense::click());
                let p = ui.painter();
                let pulse = (since.elapsed().as_secs_f32() * 3.0).sin() * 0.5 + 0.5;
                p.rect_filled(rect, rect.height() / 2.0, red.gamma_multiply(if r.hovered() { 0.32 } else { 0.18 }));
                p.circle_filled(pos2(rect.min.x + 14.0, rect.center().y), 4.0 + pulse * 1.2, red);
                p.text(pos2(rect.min.x + 26.0, rect.center().y), Align2::LEFT_CENTER, format!("{}:{:02}", secs / 60, secs % 60), FontId::monospace(13.0), fg);
                if r.on_hover_text("Recording — click (or press Print) to stop").clicked() {
                    let _ = Client::call(&Request::RecordStop);
                }
                ui.ctx().request_repaint_after(Duration::from_millis(60));
            }
            "tray" => {
                let items: Vec<tray::Item> = self.tray.lock().unwrap().items.iter().filter(|i| i.status != "Passive").cloned().collect();
                if items.is_empty() {
                    return;
                }
                let size = (ui.available_height() * 0.56).round();
                let cid = cry_shell::desktop::ctx_id(ui.ctx());
                for it in items.iter().rev() {
                    let (rect, r) = ui.allocate_exact_size(vec2(size + 14.0, ui.available_height().min(30.0)), Sense::click());
                    let open = self.tray_menu.as_ref().is_some_and(|m| m.key == it.key());
                    if open {
                        ui.painter().rect_filled(rect, rect.height() / 2.0, t.accent.gamma_multiply(0.18));
                    } else if r.hovered() {
                        ui.painter().rect_filled(rect, rect.height() / 2.0, Color32::from_white_alpha(16));
                    }
                    let ir = Rect::from_center_size(rect.center(), vec2(size, size));
                    let tex = match &it.pixmap {
                        Some(img) => Some(
                            self.tray_tex
                                .entry((cid, it.key(), it.rev))
                                .or_insert_with(|| ui.ctx().load_texture(format!("tray:{}:{}", it.key(), it.rev), (**img).clone(), egui::TextureOptions::LINEAR))
                                .clone(),
                        ),
                        None => {
                            let name = if !it.theme_path.is_empty() && !it.icon_name.starts_with('/') {
                                ["png", "svg"].iter().map(|e| format!("{}/{}.{e}", it.theme_path, it.icon_name)).find(|p| std::path::Path::new(p).is_file()).unwrap_or(it.icon_name.clone())
                            } else {
                                it.icon_name.clone()
                            };
                            self.icon_cache.get(ui.ctx(), &name, (size * 2.0) as u32)
                        }
                    };
                    match tex {
                        Some(tex) => {
                            ui.painter().image(tex.id(), ir, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
                        }
                        None => cry_shell::desktop::letter_tile(ui.painter(), ir, if it.title.is_empty() { &it.id } else { &it.title }),
                    }
                    let tip = if it.title.is_empty() { it.id.clone() } else { it.title.clone() };
                    let r = if tip.is_empty() { r } else { r.on_hover_text(tip) };
                    let Some(conn) = self.tray_conn.clone() else { continue };
                    let wants_menu = r.secondary_clicked() || (r.clicked() && it.item_is_menu);
                    if wants_menu {
                        if open {
                            self.tray_menu = None;
                        } else if let Some(menu) = &it.menu {
                            self.open_tray_menu(&conn, it, menu.clone(), rect.center().x, &frame.output);
                        } else {
                            tray::activate(&conn, it, "ContextMenu", 0, 0);
                        }
                    } else if r.clicked() {
                        self.tray_menu = None;
                        tray::activate(&conn, it, "Activate", 0, 0);
                    } else if r.middle_clicked() {
                        tray::activate(&conn, it, "SecondaryActivate", 0, 0);
                    }
                    let scroll = if r.hovered() { cry_shell::wheel(ui) } else { 0.0 };
                    if scroll != 0.0 {
                        tray::scroll(&conn, it, if scroll > 0.0 { -1 } else { 1 });
                    }
                }
            }
            _ => {}
        }
        let _ = frame;
    }

    fn open_tray_menu(&mut self, conn: &zbus::blocking::Connection, it: &tray::Item, menu: String, x: f32, output: &str) {
        self.close_wifi();
        self.calendar = None;
        let root = Arc::new(Mutex::new(None));
        let (r2, c2, bus, path, waker) = (root.clone(), conn.clone(), it.bus.clone(), menu.clone(), self.waker.clone());
        std::thread::spawn(move || {
            let m = tray::get_menu(&c2, &bus, &path);
            *r2.lock().unwrap() = Some(m.unwrap_or_default());
            waker.wake();
        });
        self.tray_menu = Some(TrayMenu { output: output.into(), key: it.key(), bus: it.bus.clone(), path: menu, x, root, open_sub: None });
    }

    fn menu_rows(&self) -> Vec<(tray::MenuNode, usize)> {
        let Some(m) = &self.tray_menu else { return vec![] };
        let root = m.root.lock().unwrap().clone().unwrap_or_default();
        let mut out = vec![];
        for c in root.children.iter().filter(|c| c.visible) {
            out.push((c.clone(), 0));
            if m.open_sub == Some(c.id) {
                for k in c.children.iter().filter(|k| k.visible) {
                    out.push((k.clone(), 1));
                }
            }
        }
        out
    }

    fn tray_menu_height(&self) -> f32 {
        let rows = self.menu_rows();
        let h: f32 = rows.iter().map(|(n, _)| if n.separator { 9.0 } else { 30.0 }).sum();
        (h + 12.0).clamp(42.0, TRAY_H - 10.0)
    }

    #[allow(deprecated)]
    fn draw_tray_menu(&mut self, ui: &mut egui::Ui, rect: Rect) {
        let t = theme();
        let a = ui.ctx().animate_bool_with_time(egui::Id::new("tray-menu-anim").with(self.tray_menu.as_ref().map(|m| m.key.clone())), true, 0.14);
        let rect = rect.translate(vec2(0.0, (1.0 - a) * -6.0));
        panel(ui.painter(), rect, 14.0, 0.96 * a);
        let loaded = self.tray_menu.as_ref().is_some_and(|m| m.root.lock().unwrap().is_some());
        if !loaded {
            ui.painter().text(rect.center(), Align2::CENTER_CENTER, "…", FontId::proportional(14.0), t.dim);
            return;
        }
        let rows = self.menu_rows();
        if rows.is_empty() {
            ui.painter().text(rect.center(), Align2::CENTER_CENTER, "No menu", FontId::proportional(13.0), t.dim);
            return;
        }
        let mut y = rect.min.y + 6.0;
        let mut clicked: Option<tray::MenuNode> = None;
        for (i, (n, depth)) in rows.iter().enumerate() {
            if n.separator {
                ui.painter().line_segment([pos2(rect.min.x + 12.0, y + 4.5), pos2(rect.max.x - 12.0, y + 4.5)], Stroke::new(1.0, Color32::from_white_alpha(22)));
                y += 9.0;
                continue;
            }
            let row = Rect::from_min_size(pos2(rect.min.x + 6.0, y), vec2(rect.width() - 12.0, 30.0));
            y += 30.0;
            if row.max.y > rect.max.y {
                break;
            }
            let r = ui.interact(row, egui::Id::new(("tray-row", i, n.id)), if n.enabled { Sense::click() } else { Sense::hover() });
            if r.hovered() && n.enabled {
                ui.painter().rect_filled(row, 8.0, t.accent.gamma_multiply(0.22));
            }
            let col = if n.enabled { t.fg } else { t.dim.gamma_multiply(0.7) };
            let mut x = row.min.x + 10.0 + *depth as f32 * 14.0;
            if let Some(on) = n.toggle {
                let b = Rect::from_center_size(pos2(x + 6.0, row.center().y), vec2(12.0, 12.0));
                ui.painter().rect_stroke(b, 3.0, Stroke::new(1.2, col), egui::StrokeKind::Inside);
                if on {
                    ui.painter().rect_filled(b.shrink(3.0), 1.5, t.accent);
                }
                x += 20.0;
            }
            ui.painter().text(pos2(x, row.center().y), Align2::LEFT_CENTER, &n.label, FontId::proportional(13.5), col);
            if !n.children.is_empty() {
                let open = self.tray_menu.as_ref().and_then(|m| m.open_sub) == Some(n.id);
                let c = pos2(row.max.x - 14.0, row.center().y);
                let pts = if open { [c + vec2(-4.0, -2.0), c + vec2(0.0, 2.5), c + vec2(4.0, -2.0)] } else { [c + vec2(-2.0, -4.0), c + vec2(2.5, 0.0), c + vec2(-2.0, 4.0)] };
                ui.painter().line(pts.to_vec(), Stroke::new(1.6, t.dim));
            }
            if r.clicked() {
                clicked = Some(n.clone());
            }
        }
        // test hook: CRY_BAR_TRAY_CLICK=<label> clicks that row once
        if let Ok(want) = std::env::var("CRY_BAR_TRAY_CLICK") {
            static DONE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
            if !DONE.swap(true, std::sync::atomic::Ordering::Relaxed) {
                clicked = rows.iter().map(|r| &r.0).find(|n| n.label == want).cloned().or(clicked);
            }
        }
        if let Some(n) = clicked {
            if !n.children.is_empty() {
                if let Some(m) = &mut self.tray_menu {
                    m.open_sub = if m.open_sub == Some(n.id) { None } else { Some(n.id) };
                }
            } else if let (Some(m), Some(conn)) = (self.tray_menu.take(), &self.tray_conn) {
                tray::menu_click(conn, &m.bus, &m.path, n.id);
            }
        }
    }

    fn workspaces(&mut self, ui: &mut egui::Ui, output: &str) {
        let t = theme();
        let st = self.state.lock().unwrap().clone();
        let style = self.cfg.workspace_style.clone();
        let h = ui.available_height().min(30.0);
        // each monitor has its own workspaces; this bar shows its monitor's
        let mine = st.workspaces.iter().any(|w| w.output == output);
        let shown: Vec<_> = st
            .workspaces
            .iter()
            .filter(|w| !mine || w.output == output)
            .filter(|w| self.cfg.show_empty_workspaces || w.windows > 0 || w.visible || w.n <= 5)
            .cloned()
            .map(|mut w| {
                // highlight what this monitor shows
                if mine {
                    w.focused = w.visible;
                }
                w
            })
            .collect();
        let (area, area_resp) = ui.allocate_exact_size(vec2(0.0, h), Sense::hover());
        let _ = area;
        let mut any_scroll = area_resp.hovered();
        for w in &shown {
            let width_target = match style.as_str() {
                "dots" => {
                    if w.focused {
                        26.0
                    } else {
                        12.0
                    }
                }
                _ => 26.0,
            };
            let id = ui.scope_id().with(("ws", w.n));
            let wd = ui.ctx().animate_value_with_time(id, width_target, 0.18);
            let (rect, resp) = ui.allocate_exact_size(vec2(wd + 4.0, h), Sense::click());
            any_scroll |= resp.hovered();
            let p = ui.painter();
            let c = rect.center();
            match style.as_str() {
                "dots" => {
                    let pill_h = 9.0;
                    let r = Rect::from_center_size(c, vec2(wd, pill_h));
                    if w.focused {
                        // gradient pill
                        let n = 8;
                        p.rect_filled(r, pill_h / 2.0, t.accent);
                        for i in 0..n {
                            let a = i as f32 / n as f32;
                            let seg = Rect::from_min_max(pos2(r.min.x + r.width() * a + pill_h / 2.0 * (1.0 - a), r.min.y), pos2(r.min.x + r.width() * (a + 1.0 / n as f32), r.max.y));
                            if a > 0.4 {
                                p.rect_filled(seg.shrink2(vec2(0.0, 0.0)).intersect(r.shrink2(vec2(pill_h / 2.0, 0.0))), 0.0, t.accent.lerp_to_gamma(t.accent2, (a - 0.4) / 0.6));
                            }
                        }
                        p.circle_filled(pos2(r.max.x - pill_h / 2.0, c.y), pill_h / 2.0, t.accent2);
                    } else if w.windows > 0 {
                        p.circle_filled(c, 4.0, if resp.hovered() { t.fg } else { t.dim });
                    } else {
                        p.circle_stroke(c, 3.5, Stroke::new(1.3, if resp.hovered() { t.fg } else { t.dim.gamma_multiply(0.6) }));
                    }
                    if w.visible && !w.focused {
                        p.circle_stroke(c, 6.5, Stroke::new(1.0, t.accent.gamma_multiply(0.6)));
                    }
                }
                _ => {
                    let label = if style == "roman" { roman(w.n).to_string() } else { w.n.to_string() };
                    let r = Rect::from_center_size(c, vec2(wd, h - 6.0));
                    if w.focused {
                        p.rect_filled(r, 8.0, t.accent);
                    } else if resp.hovered() {
                        p.rect_filled(r, 8.0, Color32::from_white_alpha(18));
                    }
                    let col = if w.focused {
                        Color32::BLACK
                    } else if w.windows > 0 {
                        t.fg
                    } else {
                        t.dim
                    };
                    p.text(c, Align2::CENTER_CENTER, label, FontId::proportional(13.0), col);
                    if w.windows > 0 && !w.focused {
                        p.circle_filled(pos2(c.x, r.max.y - 2.5), 1.6, t.accent);
                    }
                }
            }
            if resp.clicked() {
                let _ = Client::call(&Request::Workspace { n: w.n, output: w.output.clone() });
            }
        }
        if any_scroll {
            let d = cry_shell::wheel(ui);
            if d != 0.0 {
                Client::action(if d < 0.0 { "workspace next" } else { "workspace prev" });
            }
        }
    }

    fn draw_wifi(&mut self, ui: &mut egui::Ui, rect: Rect) {
        let t = theme();
        let p = ui.painter().clone();
        panel(&p, rect, 14.0, 0.97);
        // first open: quick list from cache, then a real scan
        let (scanning, scanned) = {
            let g = self.wifi.lock().unwrap();
            (g.scanning, g.scanned_at.is_some())
        };
        if scanned && !scanning && !self.wifi_rescanned {
            self.wifi_rescanned = true;
            wifi::refresh(&self.wifi, &self.waker, true);
        }
        let g = self.wifi.lock().unwrap();
        let nets = g.nets.clone();
        let enabled = g.enabled;
        let busy = g.busy.clone();
        let msg = g.msg.clone();
        let need_pw = g.need_password.clone();
        let scanning = g.scanning;
        drop(g);
        if let Some(n) = need_pw {
            self.wifi_sel = Some(n);
            self.wifi_force_pw = true;
            self.wifi.lock().unwrap().need_password = None;
        }

        let inner = rect.shrink2(vec2(14.0, 10.0));
        let mut ui = ui.new_child(UiBuilder::new().max_rect(inner).layout(egui::Layout::top_down(Align::Min)));
        ui.spacing_mut().item_spacing.y = 4.0;
        // header: title, scan, on/off, close
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new("Wi-Fi").size(16.0).strong().color(t.fg));
            ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                if ui.add(egui::Button::new("✕").frame(false)).on_hover_text("close").clicked() {
                    self.close_wifi();
                }
                // on/off switch
                let on = enabled.unwrap_or(false);
                let (r, resp) = ui.allocate_exact_size(vec2(36.0, 20.0), Sense::click());
                let k = ui.ctx().animate_bool(resp.id, on);
                ui.painter().rect_filled(r, 10.0, Color32::from_white_alpha(30).lerp_to_gamma(t.accent, k));
                ui.painter().circle_filled(pos2(r.min.x + 10.0 + k * 16.0, r.center().y), 7.0, Color32::WHITE);
                if resp.on_hover_text(if on { "turn Wi-Fi off" } else { "turn Wi-Fi on" }).clicked() && enabled.is_some() {
                    wifi::set_radio(&self.wifi, &self.waker, !on);
                    self.wifi.lock().unwrap().enabled = Some(!on);
                }
                if scanning {
                    ui.label(egui::RichText::new("scanning…").size(12.0).color(t.dim));
                    ui.ctx().request_repaint_after(Duration::from_millis(200));
                } else if on {
                    let (r, resp) = ui.allocate_exact_size(vec2(22.0, 22.0), Sense::click());
                    if resp.hovered() {
                        ui.painter().rect_filled(r, 6.0, Color32::from_white_alpha(18));
                    }
                    icons::draw(ui.painter(), r.shrink(3.0), Icon::Restart, t.fg);
                    if resp.on_hover_text("scan again").clicked() {
                        wifi::refresh(&self.wifi, &self.waker, true);
                    }
                }
            });
        });
        ui.add_space(4.0);

        let footer_h = 52.0;
        let list_h = (ui.available_height() - footer_h).max(60.0);
        if enabled == Some(false) {
            ui.allocate_ui(vec2(ui.available_width(), list_h), |ui| {
                ui.centered_and_justified(|ui| ui.label(egui::RichText::new("Wi-Fi is off").color(t.dim)));
            });
        } else if nets.is_empty() {
            ui.allocate_ui(vec2(ui.available_width(), list_h), |ui| {
                ui.centered_and_justified(|ui| ui.label(egui::RichText::new(if scanning || enabled.is_none() { "looking for networks…" } else { "no networks found" }).color(t.dim)));
            });
        } else {
            egui::ScrollArea::vertical().max_height(list_h).auto_shrink([false, false]).show(&mut ui, |ui| {
                for n in &nets {
                    self.wifi_row(ui, n, busy.as_deref());
                }
            });
        }

        // footer: status + settings
        ui.add_space(4.0);
        ui.separator();
        ui.horizontal(|ui| {
            if let Some((m, err)) = &msg {
                let c = if *err { Color32::from_rgb(255, 120, 130) } else { t.dim };
                ui.label(egui::RichText::new(m).size(12.5).color(c));
            } else if let Some(b) = &busy {
                ui.label(egui::RichText::new(format!("connecting to {b}…")).size(12.5).color(t.dim));
            }
            ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                if cry_common::which("nm-connection-editor") && ui.add(egui::Button::new(egui::RichText::new("settings").size(12.5)).frame(false)).clicked() {
                    cry_shell::desktop::spawn("nm-connection-editor");
                    self.close_wifi();
                }
            });
        });
        if busy.is_some() {
            ui.ctx().request_repaint_after(Duration::from_millis(300));
        }
    }

    fn wifi_row(&mut self, ui: &mut egui::Ui, n: &wifi::Net, busy: Option<&str>) {
        let t = theme();
        let w = ui.available_width();
        let (r, resp) = ui.allocate_exact_size(vec2(w, 36.0), Sense::click());
        let selected = self.wifi_sel.as_deref() == Some(n.ssid.as_str());
        if resp.hovered() || selected {
            ui.painter().rect_filled(r, 8.0, Color32::from_white_alpha(if selected { 22 } else { 14 }));
        }
        let fg = if n.active { t.accent } else { t.fg };
        let ir = Rect::from_center_size(pos2(r.min.x + 18.0, r.center().y), vec2(18.0, 18.0));
        icons::draw(ui.painter(), ir, Icon::Wifi(Some(n.signal as f32 / 100.0)), fg);
        let name: String = if n.ssid.chars().count() > 26 { n.ssid.chars().take(25).collect::<String>() + "…" } else { n.ssid.clone() };
        ui.painter().text(pos2(r.min.x + 36.0, r.center().y), Align2::LEFT_CENTER, name, FontId::proportional(14.0), fg);
        let right = if busy == Some(n.ssid.as_str()) {
            "connecting…".to_string()
        } else if n.active {
            "connected".to_string()
        } else if n.known {
            "saved".to_string()
        } else if n.secure {
            String::new()
        } else {
            "open".to_string()
        };
        if right.is_empty() {
            let lr = Rect::from_center_size(pos2(r.max.x - 18.0, r.center().y), vec2(14.0, 14.0));
            icons::draw(ui.painter(), lr, Icon::Lock, t.dim);
        } else {
            ui.painter().text(pos2(r.max.x - 10.0, r.center().y), Align2::RIGHT_CENTER, right, FontId::proportional(12.0), t.dim);
        }

        if resp.clicked() && busy.is_none() {
            self.wifi_force_pw = false;
            if selected {
                self.wifi_sel = None;
            } else if n.active || n.known || !n.secure {
                // connected / saved: show actions; open network: just join
                if !n.active && (n.known || !n.secure) {
                    wifi::connect(&self.wifi, &self.waker, n, None);
                    self.wifi_sel = None;
                } else {
                    self.wifi_sel = Some(n.ssid.clone());
                }
            } else {
                self.wifi_sel = Some(n.ssid.clone());
                self.wifi_pw.clear();
            }
        }
        if resp.secondary_clicked() {
            self.wifi_sel = Some(n.ssid.clone());
        }
        if !selected {
            return;
        }
        // expanded row
        // saved networks only ask again if their stored password was refused
        let ask_pw = n.secure && !n.active && (!n.known || self.wifi_force_pw);
        ui.horizontal(|ui| {
            ui.add_space(30.0);
            if n.active {
                if ui.button("Disconnect").clicked() {
                    wifi::disconnect(&self.wifi, &self.waker, &n.ssid);
                    self.wifi_sel = None;
                }
                if n.known && ui.button("Forget").clicked() {
                    wifi::forget(&self.wifi, &self.waker, &n.ssid);
                    self.wifi_sel = None;
                }
            } else if ask_pw {
                let te = egui::TextEdit::singleline(&mut self.wifi_pw).password(true).hint_text("password").desired_width(ui.available_width() - 90.0);
                let r = ui.add(te);
                if !r.has_focus() && busy.is_none() {
                    r.request_focus();
                }
                let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                let go = ui.add_enabled(self.wifi_pw.len() >= 8 || !n.secure, egui::Button::new("Connect")).clicked();
                if (enter || go) && !self.wifi_pw.is_empty() {
                    let pw = std::mem::take(&mut self.wifi_pw);
                    wifi::connect(&self.wifi, &self.waker, n, Some(pw));
                    self.wifi_sel = None;
                }
                if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                    self.wifi_sel = None;
                    self.wifi_pw.clear();
                }
            } else if n.known {
                if ui.button("Connect").clicked() {
                    wifi::connect(&self.wifi, &self.waker, n, None);
                    self.wifi_sel = None;
                }
                if ui.button("Forget").clicked() {
                    wifi::forget(&self.wifi, &self.waker, &n.ssid);
                    self.wifi_sel = None;
                }
            }
        });
        ui.add_space(4.0);
    }

    fn draw_calendar(&mut self, ui: &mut egui::Ui, rect: Rect, month: NaiveDate) {
        let t = theme();
        let p = ui.painter().clone();
        panel(&p, rect, 14.0, 0.96);
        let today = Local::now().date_naive();
        let head = Rect::from_min_size(rect.min + vec2(14.0, 10.0), vec2(rect.width() - 28.0, 30.0));
        p.text(head.left_center(), Align2::LEFT_CENTER, month.format("%B %Y").to_string(), FontId::proportional(16.0), t.fg);
        // prev / next
        let nav = |ui: &mut egui::Ui, r: Rect, label: &str| -> bool {
            let resp = ui.interact(r, ui.scope_id().with(label), Sense::click());
            if resp.hovered() {
                ui.painter().rect_filled(r, 6.0, Color32::from_white_alpha(18));
            }
            ui.painter().text(r.center(), Align2::CENTER_CENTER, label, FontId::proportional(16.0), t.fg);
            resp.clicked()
        };
        let next_r = Rect::from_center_size(pos2(head.max.x - 12.0, head.center().y), vec2(24.0, 24.0));
        let prev_r = Rect::from_center_size(pos2(head.max.x - 42.0, head.center().y), vec2(24.0, 24.0));
        if nav(ui, prev_r, "<") {
            self.calendar = Some(if month.month() == 1 { NaiveDate::from_ymd_opt(month.year() - 1, 12, 1) } else { NaiveDate::from_ymd_opt(month.year(), month.month() - 1, 1) }.unwrap());
        }
        if nav(ui, next_r, ">") {
            self.calendar = Some(if month.month() == 12 { NaiveDate::from_ymd_opt(month.year() + 1, 1, 1) } else { NaiveDate::from_ymd_opt(month.year(), month.month() + 1, 1) }.unwrap());
        }
        let grid_top = head.max.y + 10.0;
        let cw = (rect.width() - 28.0) / 7.0;
        for (i, d) in ["Mo", "Tu", "We", "Th", "Fr", "Sa", "Su"].iter().enumerate() {
            p.text(pos2(rect.min.x + 14.0 + cw * (i as f32 + 0.5), grid_top + 8.0), Align2::CENTER_CENTER, *d, FontId::proportional(11.5), t.dim);
        }
        let offset = month.weekday().num_days_from_monday() as i64;
        let days = {
            let next = if month.month() == 12 { NaiveDate::from_ymd_opt(month.year() + 1, 1, 1) } else { NaiveDate::from_ymd_opt(month.year(), month.month() + 1, 1) }.unwrap();
            (next - month).num_days()
        };
        for d in 0..days {
            let cell = offset + d;
            let (col, row) = (cell % 7, cell / 7);
            let c = pos2(rect.min.x + 14.0 + cw * (col as f32 + 0.5), grid_top + 34.0 + row as f32 * 30.0);
            let date = month + chrono::Duration::days(d);
            let is_today = date == today;
            if is_today {
                p.circle_filled(c, 13.0, t.accent);
            }
            let color = if is_today {
                Color32::BLACK
            } else if col >= 5 {
                t.dim
            } else {
                t.fg
            };
            p.text(c, Align2::CENTER_CENTER, (d + 1).to_string(), FontId::proportional(13.5), color);
        }
    }
}

fn main() {
    if std::env::args().any(|a| a == "--help" || a == "-h") {
        println!("cry-bar — crywm's panel. Config: {}", BarConfig::path().display());
        return;
    }
    if let Err(e) = cry_shell::run(Bar::new) {
        eprintln!("cry-bar: {e}");
        std::process::exit(1);
    }
}

impl Bar {
    fn draw_sound(&mut self, ui: &mut egui::Ui, rect: Rect) {
        let t = theme();
        let p = ui.painter().clone();
        panel(&p, rect, 14.0, 0.97);
        let vol = self.stats.lock().unwrap().volume.clone();
        let (sinks, players, loaded) = {
            let g = self.sound.lock().unwrap();
            (g.sinks.clone(), g.players.clone(), g.loaded)
        };
        let inner = rect.shrink(16.0);
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(inner).layout(egui::Layout::top_down(egui::Align::Min)));
        let ui = &mut child;
        ui.label(egui::RichText::new("Sound").size(16.0).strong().color(t.fg));
        ui.add_space(8.0);
        match vol {
            Some(v) => {
                ui.horizontal(|ui| {
                    // mute button
                    let (r, resp) = ui.allocate_exact_size(vec2(34.0, 34.0), egui::Sense::click());
                    ui.painter().circle_filled(r.center(), 17.0, if v.muted { Color32::from_white_alpha(14) } else { t.accent.gamma_multiply(0.3) });
                    cry_shell::icons::draw(ui.painter(), r.shrink(9.0), Icon::Volume(v.level, v.muted), if v.muted { t.dim } else { t.fg });
                    if resp.on_hover_text(if v.muted { "Unmute" } else { "Mute" }).clicked() {
                        sys::set_volume("mute", false);
                        self.refresh_soon();
                    }
                    let mut pct = (v.level * 100.0).round();
                    ui.spacing_mut().slider_width = SOUND_W - 140.0;
                    let s = ui.add(egui::Slider::new(&mut pct, 0.0..=100.0).show_value(false));
                    ui.label(egui::RichText::new(format!("{pct:.0}%")).color(t.fg));
                    if s.changed() {
                        sys::set_volume(&format!("{pct:.0}"), false);
                        self.stats.lock().unwrap().volume = Some(sys::Volume { level: pct / 100.0, muted: v.muted });
                    }
                    if s.drag_stopped() {
                        self.refresh_soon();
                    }
                });
            }
            None => {
                ui.label(egui::RichText::new("No sound server is running.").color(t.fg));
                ui.label(egui::RichText::new("crywm starts PipeWire at login unless [general] start_audio = false.").small().color(t.dim));
            }
        }
        ui.add_space(12.0);
        ui.label(egui::RichText::new("OUTPUT").size(11.0).color(t.dim));
        ui.add_space(2.0);
        if sinks.is_empty() {
            ui.label(egui::RichText::new(if loaded { "no output devices" } else { "…" }).color(t.dim));
        }
        for s in sinks.iter().take(5) {
            let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 30.0), egui::Sense::click());
            if s.default {
                ui.painter().rect_filled(r, 8.0, t.accent.gamma_multiply(0.18));
            } else if resp.hovered() {
                ui.painter().rect_filled(r, 8.0, Color32::from_white_alpha(10));
            }
            ui.painter().circle_stroke(pos2(r.min.x + 14.0, r.center().y), 5.0, Stroke::new(1.5, if s.default { t.accent } else { t.dim }));
            if s.default {
                ui.painter().circle_filled(pos2(r.min.x + 14.0, r.center().y), 2.5, t.accent);
            }
            let name = if s.desc.chars().count() > 38 { s.desc.chars().take(36).collect::<String>() + "…" } else { s.desc.clone() };
            ui.painter().text(pos2(r.min.x + 28.0, r.center().y), Align2::LEFT_CENTER, name, FontId::proportional(13.5), t.fg);
            if resp.clicked() && !s.default {
                let n = s.name.clone();
                std::thread::spawn(move || sound::set_sink(&n));
                self.sound.lock().unwrap().sinks.iter_mut().for_each(|x| x.default = x.name == s.name);
                self.refresh_soon();
            }
        }
        ui.add_space(12.0);
        ui.label(egui::RichText::new("NOW PLAYING").size(11.0).color(t.dim));
        ui.add_space(4.0);
        if players.is_empty() {
            ui.label(egui::RichText::new("Nothing is playing").color(t.dim));
        }
        // test hook: CRY_BAR_SOUND_PRESS=Next presses a player button once
        if let (Ok(m), Some(pl)) = (std::env::var("CRY_BAR_SOUND_PRESS"), players.first()) {
            if !self.sound_pressed {
                self.sound_pressed = true;
                let m: &'static str = match m.as_str() { "Next" => "Next", "Previous" => "Previous", _ => "PlayPause" };
                sound::control(&pl.bus, m);
            }
        }
        for pl in players.iter().take(2) {
            let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 62.0), egui::Sense::hover());
            ui.painter().rect_filled(r, 10.0, Color32::from_white_alpha(8));
            let title = if pl.title.is_empty() { pl.app.clone() } else { pl.title.clone() };
            let clip = |s: &str, n: usize| if s.chars().count() > n { s.chars().take(n - 1).collect::<String>() + "…" } else { s.to_string() };
            ui.painter().text(pos2(r.min.x + 12.0, r.min.y + 18.0), Align2::LEFT_CENTER, clip(&title, 26), FontId::proportional(14.0), t.fg);
            let sub = if pl.artist.is_empty() { pl.app.clone() } else { format!("{} · {}", pl.artist, pl.app) };
            ui.painter().text(pos2(r.min.x + 12.0, r.min.y + 40.0), Align2::LEFT_CENTER, clip(&sub, 30), FontId::proportional(12.0), t.dim);
            // prev / play-pause / next
            for (k, method) in [(0, "Previous"), (1, "PlayPause"), (2, "Next")] {
                let c = pos2(r.max.x - 92.0 + k as f32 * 32.0, r.center().y);
                let br = Rect::from_center_size(c, vec2(28.0, 28.0));
                #[allow(deprecated)]
                let resp = ui.interact(br, egui::Id::new(("mpris", &pl.bus, k)), egui::Sense::click());
                if resp.hovered() || k == 1 {
                    ui.painter().circle_filled(c, 14.0, if k == 1 { t.accent.gamma_multiply(0.35) } else { Color32::from_white_alpha(16) });
                }
                let col = t.fg;
                let pp = ui.painter();
                match k {
                    1 if pl.playing => {
                        pp.rect_filled(Rect::from_center_size(c - vec2(3.0, 0.0), vec2(3.0, 11.0)), 1.0, col);
                        pp.rect_filled(Rect::from_center_size(c + vec2(3.0, 0.0), vec2(3.0, 11.0)), 1.0, col);
                    }
                    1 => {
                        pp.add(egui::Shape::convex_polygon(vec![c + vec2(-3.5, -6.0), c + vec2(6.0, 0.0), c + vec2(-3.5, 6.0)], col, Stroke::NONE));
                    }
                    _ => {
                        let d = if k == 0 { -1.0 } else { 1.0 };
                        pp.add(egui::Shape::convex_polygon(vec![c + vec2(-4.0 * d, -5.0), c + vec2(3.0 * d, 0.0), c + vec2(-4.0 * d, 5.0)], col, Stroke::NONE));
                        pp.line_segment([c + vec2(4.5 * d, -5.0), c + vec2(4.5 * d, 5.0)], Stroke::new(1.8, col));
                    }
                }
                if resp.clicked() {
                    sound::control(&pl.bus, method);
                    if method == "PlayPause" {
                        if let Some(x) = self.sound.lock().unwrap().players.iter_mut().find(|x| x.bus == pl.bus) {
                            x.playing = !x.playing;
                        }
                    }
                }
            }
        }
        if cry_common::which("pavucontrol") {
            ui.add_space(8.0);
            if ui.add(egui::Button::new(egui::RichText::new("More sound settings").size(12.5)).frame(false)).clicked() {
                cry_shell::desktop::spawn("pavucontrol");
                self.close_wifi();
            }
        }
    }
}
