//! weep's own pages, drawn with egui (no Chromium, no RAM): the new-tab page
//! and weep:settings / history / bookmarks / downloads / about.
#![allow(deprecated)]

use crate::{
    block,
    draw::{self, ease_out, th},
    settings::{self, Memory, Shortcut, ACCENTS, ENGINES},
    ui::{download_row, host_of, Weep},
    wizard::settings_rows,
};
use egui::{pos2, vec2, Align, Align2, Color32, FontId, Id, Key, Layout, Rect, Sense, Stroke, StrokeKind, Ui, UiBuilder};
use std::time::{Duration, Instant};

// ───────────── local time without a date crate ─────────────

/// Seconds east of UTC (asks `date` once every 10 minutes).
fn tz_offset() -> i64 {
    thread_local! {
        static C: std::cell::Cell<(Option<Instant>, i64)> = const { std::cell::Cell::new((None, 0)) };
    }
    C.with(|c| {
        let (at, v) = c.get();
        if at.is_some_and(|a| a.elapsed() < Duration::from_secs(600)) {
            return v;
        }
        let z = std::process::Command::new("date").arg("+%z").output().ok().map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap_or_default();
        let v = if z.len() == 5 {
            let sign = if z.starts_with('-') { -1 } else { 1 };
            let h: i64 = z[1..3].parse().unwrap_or(0);
            let m: i64 = z[3..5].parse().unwrap_or(0);
            sign * (h * 3600 + m * 60)
        } else {
            0
        };
        c.set((Some(Instant::now()), v));
        v
    })
}

pub struct Local {
    pub year: i64,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub min: u32,
    pub weekday: usize,
    pub days: i64,
}

/// Unix seconds → local calendar time.
pub fn local(ts: u64) -> Local {
    civil(ts as i64 + tz_offset())
}

/// Seconds (already shifted to local time) → calendar (Howard Hinnant's civil-from-days).
fn civil(t: i64) -> Local {
    let days = t.div_euclid(86400);
    let secs = t.rem_euclid(86400);
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = yoe + era * 400 + (month <= 2) as i64;
    Local { year, month, day, hour: (secs / 3600) as u32, min: ((secs % 3600) / 60) as u32, weekday: ((days + 4).rem_euclid(7)) as usize, days }
}

const WEEKDAYS: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
const MONTHS: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];

fn day_label(l: &Local, today: i64) -> String {
    match today - l.days {
        0 => "Today".into(),
        1 => "Yesterday".into(),
        2..=6 => WEEKDAYS[l.weekday].into(),
        _ => format!("{} {} {}", l.day, MONTHS[(l.month - 1) as usize], l.year),
    }
}

// ───────────── the new-tab page ─────────────

impl Weep {
    pub fn new_tab_page(&mut self, ui: &mut Ui, rect: Rect) {
        let t = th();
        let ctx = ui.ctx().clone();
        let cfg = settings::get();
        let p = ui.painter().clone().with_clip_rect(rect);
        let private = self.tabs[self.cur].private;
        let tid = self.tabs[self.cur].id;
        p.rect_filled(rect, 12.0, if private { Color32::from_rgb(20, 15, 28) } else { Color32::from_rgb(15, 15, 20) });
        let time = ctx.input(|i| i.time) as f32;
        let (a1, a2) = if private { (Color32::from_rgb(150, 90, 240), Color32::from_rgb(90, 60, 200)) } else { (t.accent, t.accent2) };
        match cfg.ntp_background.as_str() {
            "aurora" => {
                draw::aurora(&p, rect, if cfg.motion { time } else { 0.0 }, a1, a2);
                if cfg.motion {
                    ctx.request_repaint_after(Duration::from_millis(40));
                }
            }
            "glow" => {
                for i in 0..14 {
                    let k = i as f32 / 14.0;
                    p.circle_filled(pos2(rect.center().x, rect.min.y + rect.height() * 0.32), 340.0 * (1.0 - k), a1.gamma_multiply(0.006 + 0.004 * k));
                }
            }
            _ => {}
        }
        let enter = |delay: f32| ease_out((draw::age(&ctx, ("ntp", tid)) - delay) / 0.45);
        let now = local(crate::store::now());
        let mut y = rect.min.y + rect.height() * 0.2;
        if private {
            let k = enter(0.0);
            draw::mask(&p, pos2(rect.center().x, y + 10.0 - (1.0 - k) * 10.0), 54.0, Color32::from_rgb(190, 140, 255).gamma_multiply(k));
            p.text(pos2(rect.center().x, y + 60.0), Align2::CENTER_CENTER, "Private tab", FontId::proportional(30.0), t.fg.gamma_multiply(k));
            p.text(pos2(rect.center().x, y + 92.0), Align2::CENTER_CENTER, "No history, cookies or cache are kept — all gone when the last private tab closes.", FontId::proportional(13.5), t.dim.gamma_multiply(k));
            y += 140.0;
        } else {
            let greet = match now.hour {
                5..=11 => "Good morning",
                12..=17 => "Good afternoon",
                18..=22 => "Good evening",
                _ => "Up late",
            };
            let greet = if cfg.name.trim().is_empty() { greet.to_string() } else { format!("{greet}, {}", cfg.name.trim()) };
            if cfg.ntp_clock {
                let k = enter(0.0);
                p.text(pos2(rect.center().x, y - (1.0 - k) * 12.0), Align2::CENTER_CENTER, &greet, FontId::proportional(15.0), t.dim.gamma_multiply(k));
                let k = enter(0.06);
                p.text(pos2(rect.center().x, y + 52.0 - (1.0 - k) * 12.0), Align2::CENTER_CENTER, format!("{:02}:{:02}", now.hour, now.min), FontId::proportional(76.0), t.fg.gamma_multiply(k));
                p.text(pos2(rect.center().x, y + 104.0), Align2::CENTER_CENTER, format!("{}, {} {}", WEEKDAYS[now.weekday], now.day, MONTHS[(now.month - 1) as usize]), FontId::proportional(14.5), t.dim.gamma_multiply(k));
                y += 140.0;
            } else {
                p.text(pos2(rect.center().x, y + 50.0), Align2::CENTER_CENTER, &greet, FontId::proportional(30.0), t.fg.gamma_multiply(enter(0.0)));
                y += 100.0;
            }
        }
        // search
        let k = enter(0.12);
        let sw = 580.0f32.min(rect.width() - 40.0);
        let sr = Rect::from_center_size(pos2(rect.center().x, y + 28.0 + (1.0 - k) * 10.0), vec2(sw, 50.0));
        let focused = ctx.memory(|m| m.has_focus(Id::new("ntp-search")));
        let fk = draw::anim(&ctx, "ntp-focus", focused, 0.2);
        p.rect_filled(sr.translate(vec2(0.0, 6.0)), 25.0, Color32::from_black_alpha((60.0 * k) as u8));
        p.rect_filled(sr, 25.0, draw::FIELD.gamma_multiply(k));
        p.rect_stroke(sr, 25.0, Stroke::new(1.0 + fk * 0.5, draw::lerp_color(Color32::from_white_alpha(18), t.accent.gamma_multiply(0.8), fk).gamma_multiply(k)), StrokeKind::Inside);
        let engine_url = if cfg.engine == "custom" { cfg.custom_search.clone() } else { format!("https://{}", cfg.engine().host) };
        draw::site_icon(ui, Rect::from_center_size(pos2(sr.min.x + 27.0, sr.center().y), vec2(22.0, 22.0)), &engine_url, &cfg.engine_name(), cfg.engine == "custom", true);
        let inner = Rect::from_min_max(pos2(sr.min.x + 50.0, sr.min.y), pos2(sr.max.x - 20.0, sr.max.y));
        let mut child = ui.new_child(UiBuilder::new().max_rect(inner).layout(Layout::left_to_right(Align::Center)));
        child.set_opacity(k);
        let r = child.add(
            egui::TextEdit::singleline(&mut self.ntp_query)
                .id(Id::new("ntp-search"))
                .frame(egui::Frame::NONE)
                .font(FontId::proportional(16.0))
                .hint_text(egui::RichText::new(format!("Search {} privately", cfg.engine_name())).color(t.dim.gamma_multiply(0.8)))
                .desired_width(inner.width()),
        );
        let addr_focused = ctx.memory(|m| m.has_focus(Id::new("address")));
        let overlay_open = ctx.memory(|m| m.focused().is_some_and(|f| f != Id::new("ntp-search") && f != Id::new("address")));
        if !addr_focused && !overlay_open && !r.has_focus() {
            r.request_focus();
        }
        if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) && !self.ntp_query.trim().is_empty() {
            let q = std::mem::take(&mut self.ntp_query);
            self.navigate(&q);
            return;
        }
        y = sr.max.y + 36.0;

        // shortcut tiles: the sites' real icons
        if !private {
            let tile = vec2(104.0, 100.0);
            let gap = 12.0;
            let per_row = (((rect.width() - 60.0 + gap) / (tile.x + gap)) as usize).clamp(1, 8);
            let n = cfg.shortcuts.len().min(16);
            let total = n + 1;
            let mut go = None;
            let mut add = false;
            for i in 0..total {
                let row = i / per_row;
                let in_row = (total - row * per_row).min(per_row);
                let col = i % per_row;
                let row_w = in_row as f32 * tile.x + (in_row.saturating_sub(1)) as f32 * gap;
                let tr = Rect::from_min_size(pos2(rect.center().x - row_w / 2.0 + col as f32 * (tile.x + gap), y + row as f32 * (tile.y + gap)), tile);
                if tr.max.y > rect.max.y - 40.0 {
                    break;
                }
                let k = enter(0.18 + i as f32 * 0.035);
                let id = if i < n { cfg.shortcuts[i].url.clone() } else { "+add".into() };
                let resp = ui.interact(tr, Id::new(("sc", &id)), Sense::click());
                let h = draw::anim(&ctx, ("sch", &id), resp.hovered(), 0.15);
                let tr = tr.translate(vec2(0.0, (1.0 - k) * 16.0 - h * 3.0));
                let mut pp = p.clone();
                pp.set_opacity(k);
                if h > 0.0 {
                    pp.rect_filled(tr.translate(vec2(0.0, 6.0)), 18.0, Color32::from_black_alpha((50.0 * h) as u8));
                    pp.rect_filled(tr, 18.0, Color32::from_white_alpha((14.0 * h) as u8));
                }
                let ir = Rect::from_center_size(pos2(tr.center().x, tr.min.y + 38.0), vec2(48.0, 48.0) * (1.0 + 0.05 * h));
                if i < n {
                    let s = &cfg.shortcuts[i];
                    let mut sub = ui.new_child(UiBuilder::new().max_rect(rect));
                    sub.set_opacity(k);
                    draw::site_icon(&sub, ir, &s.url, &s.name, true, true);
                    pp.text(pos2(tr.center().x, tr.max.y - 14.0), Align2::CENTER_CENTER, draw::fit(&pp, &s.name, &FontId::proportional(12.5), tile.x - 12.0), FontId::proportional(12.5), draw::lerp_color(t.dim, t.fg, h));
                    if resp.clicked() {
                        go = Some(s.url.clone());
                    }
                    if resp.middle_clicked() {
                        self.new_tab(&s.url, false);
                    }
                    resp.on_hover_text(&s.url);
                } else {
                    pp.rect_stroke(ir, 14.0, Stroke::new(1.5, Color32::from_white_alpha((30.0 + 40.0 * h) as u8)), StrokeKind::Inside);
                    draw::plus(&pp, ir.center(), 8.0, draw::lerp_color(t.dim, t.fg, h), 2.0);
                    pp.text(pos2(tr.center().x, tr.max.y - 14.0), Align2::CENTER_CENTER, "Add", FontId::proportional(12.5), t.dim);
                    if resp.clicked() {
                        add = true;
                    }
                }
            }
            if let Some(u) = go {
                self.navigate(&u);
            }
            if add {
                self.section = 3;
                self.open_internal("settings");
            }
        }

        // privacy counter
        if cfg.ntp_stats && !private {
            let total = block::TOTAL.load(std::sync::atomic::Ordering::Relaxed);
            let rules = block::rule_count();
            let line = if !cfg.block_ads {
                "ad & tracker blocking is off".to_string()
            } else if rules == 0 {
                "blocklists loading…".to_string()
            } else {
                format!("{total} trackers & ads blocked this session   ·   {rules} rules   ·   type :settings for everything else")
            };
            let pos = pos2(rect.center().x, rect.max.y - 24.0);
            let g = p.layout_no_wrap(line, FontId::proportional(12.0), t.dim.gamma_multiply(0.85));
            draw::shield_icon(&p, Rect::from_center_size(pos2(pos.x - g.size().x / 2.0 - 12.0, pos.y), vec2(11.0, 12.0)), t.accent.gamma_multiply(0.8), true);
            p.galley(pos - g.size() / 2.0, g, t.dim);
        }
    }

    // ───────────── weep:pages ─────────────

    pub fn internal_page(&mut self, ui: &mut Ui, rect: Rect, name: &str) {
        let p = ui.painter().clone();
        p.rect_filled(rect, 12.0, Color32::from_rgb(15, 15, 20));
        let k = ease_out(draw::age(ui.ctx(), ("page-in", name)) / 0.3);
        let body = rect.shrink2(vec2(0.0, 0.0)).translate(vec2(0.0, (1.0 - k) * 12.0));
        let mut child = ui.new_child(UiBuilder::new().max_rect(body).layout(Layout::top_down(Align::Min)));
        child.set_clip_rect(rect);
        child.set_opacity(k);
        match name {
            "settings" => self.settings_page(&mut child, body),
            "about" => {
                self.section = 5;
                self.tabs[self.cur].url = "weep:settings".into();
                self.settings_page(&mut child, body)
            }
            "history" => self.history_page(&mut child, body),
            "bookmarks" => self.bookmarks_page(&mut child, body),
            "downloads" => self.downloads_page(&mut child, body),
            _ => {
                child.label("unknown page");
            }
        }
    }

    fn page_column(ui: &mut Ui, rect: Rect, title: &str, sub: &str, add: impl FnOnce(&mut Ui)) {
        let t = th();
        let w = 760.0f32.min(rect.width() - 48.0);
        let col = Rect::from_min_max(pos2(rect.center().x - w / 2.0, rect.min.y + 34.0), pos2(rect.center().x + w / 2.0, rect.max.y));
        let mut c = ui.new_child(UiBuilder::new().max_rect(col).layout(Layout::top_down(Align::Min)));
        c.label(egui::RichText::new(title).size(28.0).strong().color(t.fg));
        c.add_space(2.0);
        c.label(egui::RichText::new(sub).size(13.5).color(t.dim));
        c.add_space(18.0);
        egui::ScrollArea::vertical().id_salt(title).auto_shrink([false, false]).show(&mut c, |ui| {
            ui.set_width(w);
            add(ui);
            ui.add_space(30.0);
        });
    }

    fn settings_page(&mut self, ui: &mut Ui, rect: Rect) {
        let t = th();
        let ctx = ui.ctx().clone();
        const SECTIONS: [&str; 6] = ["General", "Privacy", "Appearance", "New tab", "Memory", "About"];
        // sidebar
        let side = Rect::from_min_max(pos2(rect.min.x + 18.0, rect.min.y + 30.0), pos2(rect.min.x + 210.0, rect.max.y - 20.0));
        let p = ui.painter().clone();
        p.text(side.min + vec2(14.0, 0.0), Align2::LEFT_TOP, "Settings", FontId::proportional(24.0), t.fg);
        let item_h = 40.0;
        let y0 = side.min.y + 54.0;
        let sel_y = draw::glide(&ctx, "set-sel", y0 + self.section as f32 * item_h, 0.2);
        p.rect_filled(Rect::from_min_size(pos2(side.min.x, sel_y), vec2(side.width(), item_h - 4.0)), 10.0, t.accent.gamma_multiply(0.16));
        p.rect_filled(Rect::from_min_size(pos2(side.min.x, sel_y + 9.0), vec2(3.0, item_h - 22.0)), 2.0, t.accent);
        for (i, s) in SECTIONS.iter().enumerate() {
            let r = Rect::from_min_size(pos2(side.min.x, y0 + i as f32 * item_h), vec2(side.width(), item_h - 4.0));
            let resp = ui.interact(r, Id::new(("setsec", i)), Sense::click());
            let h = draw::anim(&ctx, ("setsech", i), resp.hovered() && i != self.section, 0.12);
            if h > 0.0 {
                p.rect_filled(r, 10.0, Color32::from_white_alpha((8.0 * h) as u8));
            }
            let ic = pos2(r.min.x + 22.0, r.center().y);
            let col = if i == self.section { t.accent } else { t.dim };
            match i {
                0 => draw::glass(&p, ic, col),
                1 => draw::shield_icon(&p, Rect::from_center_size(ic, vec2(12.0, 14.0)), col, false),
                2 => {
                    p.circle_stroke(ic, 6.5, Stroke::new(1.5, col));
                    p.circle_filled(ic + vec2(-2.0, -1.5), 2.0, col);
                }
                3 => {
                    for (dx, dy) in [(-3.5, -3.5), (3.5, -3.5), (-3.5, 3.5), (3.5, 3.5)] {
                        p.rect_filled(Rect::from_center_size(ic + vec2(dx, dy), vec2(5.5, 5.5)), 1.5, col);
                    }
                }
                4 => {
                    p.rect_stroke(Rect::from_center_size(ic, vec2(14.0, 10.0)), 2.0, Stroke::new(1.5, col), StrokeKind::Inside);
                    for dx in [-3.5, 0.0, 3.5] {
                        p.line_segment([ic + vec2(dx, 5.0), ic + vec2(dx, 8.0)], Stroke::new(1.5, col));
                    }
                }
                _ => draw::gear(&p, ic, 7.0, col),
            }
            p.text(pos2(r.min.x + 42.0, r.center().y), Align2::LEFT_CENTER, *s, FontId::proportional(14.0), if i == self.section { t.fg } else { draw::lerp_color(t.dim, t.fg, h) });
            if resp.clicked() && self.section != i {
                self.section = i;
                draw::replay(&ctx, ("set-content", i));
            }
        }
        // content
        let content = Rect::from_min_max(pos2(side.max.x + 36.0, rect.min.y + 30.0), pos2(rect.max.x - 30.0, rect.max.y));
        let w = 700.0f32.min(content.width());
        let content = Rect::from_min_size(content.min, vec2(w, content.height()));
        let k = ease_out(draw::age(&ctx, ("set-content", self.section)) / 0.25);
        let mut c = ui.new_child(UiBuilder::new().max_rect(content.translate(vec2((1.0 - k) * 14.0, 0.0))).layout(Layout::top_down(Align::Min)));
        c.set_opacity(k);
        c.label(egui::RichText::new(SECTIONS[self.section]).size(22.0).strong());
        c.add_space(14.0);
        let section = self.section;
        egui::ScrollArea::vertical().id_salt(("setscroll", section)).auto_shrink([false, false]).show(&mut c, |ui| {
            ui.set_width(w - 12.0);
            match section {
                0 => self.set_general(ui),
                1 => self.set_privacy(ui),
                2 => set_look(ui),
                3 => self.set_newtab(ui),
                4 => self.set_memory(ui),
                _ => self.set_about(ui),
            }
            ui.add_space(40.0);
        });
    }

    fn set_general(&mut self, ui: &mut Ui) {
        let t = th();
        let mut cfg = settings::get();
        heading(ui, "Search engine", "used when you type words in the address bar or on the new tab");
        let w = ui.available_width();
        let cols = 4;
        let gap = 10.0;
        let cw = (w - gap * (cols - 1) as f32) / cols as f32;
        let (area, _) = ui.allocate_exact_size(vec2(w, 2.0 * (58.0 + gap)), Sense::hover());
        for (i, e) in ENGINES.iter().enumerate() {
            let r = Rect::from_min_size(pos2(area.min.x + (i % cols) as f32 * (cw + gap), area.min.y + (i / cols) as f32 * (58.0 + gap)), vec2(cw, 58.0));
            let sel = cfg.engine == e.id;
            if draw::choice(ui, r, ("seteng", e.id), sel).clicked() {
                settings::update(|s| s.engine = e.id.into());
            }
            draw::site_icon(ui, Rect::from_center_size(pos2(r.min.x + 26.0, r.center().y), vec2(26.0, 26.0)), &format!("https://{}", e.host), e.name, false, true);
            ui.painter().text(pos2(r.min.x + 48.0, r.center().y - 8.0), Align2::LEFT_CENTER, e.name, FontId::proportional(13.5), t.fg);
            let dots: String = "●".repeat(e.privacy as usize) + &"○".repeat(3 - e.privacy as usize);
            ui.painter().text(pos2(r.min.x + 48.0, r.center().y + 10.0), Align2::LEFT_CENTER, format!("privacy {dots}"), FontId::proportional(10.5), t.dim);
            draw::tick_badge(ui.painter(), pos2(r.max.x - 14.0, r.min.y + 14.0), draw::anim(ui.ctx(), ("setengt", e.id), sel, 0.2));
        }
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            let mut on = cfg.engine == "custom";
            if draw::toggle(ui, "set-custom", &mut on) {
                settings::update(|s| s.engine = if on && s.custom_search.contains("%s") { "custom".into() } else { "ddg".into() });
            }
            ui.label(egui::RichText::new("my own:").color(t.dim));
            let r = ui.add(egui::TextEdit::singleline(&mut cfg.custom_search).hint_text("https://searx.example/search?q=%s").desired_width(380.0));
            if r.changed() {
                let v = cfg.custom_search.clone();
                settings::update(|s| {
                    s.custom_search = v.clone();
                    if v.contains("%s") {
                        s.engine = "custom".into();
                    }
                });
            }
        });
        ui.add_space(24.0);
        heading(ui, "Starting up", "");
        let mut c = cfg.clone();
        if settings_rows(ui, "setgen", [
            ("Reopen my tabs", "weep starts where you left off (tabs sleep until you open them)", &mut c.restore_session),
            ("Suggestions while typing", "from your bookmarks and history — computed on this computer", &mut c.suggestions),
        ]) {
            settings::update(|s| {
                s.restore_session = c.restore_session;
                s.suggestions = c.suggestions;
            });
        }
        ui.add_space(24.0);
        heading(ui, "Your name", "for the new-tab greeting");
        let mut name = cfg.name.clone();
        if ui.add(egui::TextEdit::singleline(&mut name).hint_text("optional").desired_width(260.0)).changed() {
            settings::update(|s| s.name = name.clone());
        }
        ui.add_space(24.0);
        heading(ui, "Downloads", &format!("files are saved to {}", crate::engine::downloads_dir().display()));
    }

    fn set_privacy(&mut self, ui: &mut Ui) {
        let t = th();
        let mut c = settings::get();
        heading(ui, "Protection", "");
        if settings_rows(ui, "setpriv", [
            ("Block ads & trackers", "EasyList + EasyPrivacy, refreshed every 4 days", &mut c.block_ads),
            ("Block third-party cookies", "sites can't follow you across the web", &mut c.block_third_party_cookies),
            ("HTTPS only", "asks before opening an unencrypted page", &mut c.https_only),
            ("Send Do Not Track", "a polite request; some sites honour it", &mut c.do_not_track),
            ("JavaScript", "turning it off breaks most modern sites, but stops a lot of tracking", &mut c.javascript),
        ]) {
            settings::update(|s| {
                s.block_ads = c.block_ads;
                s.block_third_party_cookies = c.block_third_party_cookies;
                s.https_only = c.https_only;
                s.do_not_track = c.do_not_track;
                s.javascript = c.javascript;
            });
        }
        ui.add_space(24.0);
        heading(ui, "What weep remembers", "");
        if settings_rows(ui, "setmem", [
            ("Keep history", "only on this computer", &mut c.history),
            ("Clear everything on exit", "cookies, history and cache are wiped when weep closes", &mut c.clear_on_exit),
        ]) {
            settings::update(|s| {
                s.history = c.history;
                s.clear_on_exit = c.clear_on_exit;
            });
        }
        ui.add_space(12.0);
        ui.horizontal(|ui| {
            if draw::button(ui, "Delete cookies & history now", false).clicked() {
                self.clear_data();
            }
            ui.add_space(8.0);
            if draw::button(ui, "Open a private tab", false).clicked() {
                self.navigate(":private");
            }
        });
        ui.add_space(24.0);
        let allowed: Vec<String> = block::allowed_sites().read().unwrap().iter().cloned().collect();
        heading(ui, "Sites with blocking turned off", if allowed.is_empty() { "none — use the shield in the toolbar to switch it off for a broken site" } else { "" });
        for s in allowed {
            ui.horizontal(|ui| {
                draw::site_icon(ui, Rect::from_min_size(ui.cursor().min + vec2(0.0, 4.0), vec2(18.0, 18.0)), &format!("https://{s}"), &s, false, false);
                ui.add_space(26.0);
                ui.label(&s);
                if ui.small_button("turn blocking back on").clicked() {
                    block::toggle_site(&s);
                }
            });
        }
        ui.add_space(24.0);
        heading(ui, "Always on", "");
        for line in [
            "no telemetry, crash reports, sync, safe-browsing lookups or search prefetch",
            "WebRTC can't reveal your real or local IP",
            "privacy-sandbox ad APIs (Topics, FLEDGE, attribution) are off",
            "no password / card / address saving inside Chromium",
            "tab icons come from the page you loaded; tile icons straight from each site",
        ] {
            ui.horizontal(|ui| {
                let (r, _) = ui.allocate_exact_size(vec2(16.0, 18.0), Sense::hover());
                draw::check(ui.painter(), r.center(), 4.0, Color32::from_rgb(110, 220, 150), 1.6);
                ui.label(egui::RichText::new(line).size(13.0).color(t.dim));
            });
        }
        ui.add_space(8.0);
        ui.label(egui::RichText::new("Known gap: Chromium asks www.google.com once per start whether its \"AI mode\" is available (no browsing data is sent).").size(12.0).color(t.dim.gamma_multiply(0.8)));
    }

    fn set_newtab(&mut self, ui: &mut Ui) {
        let t = th();
        let cfg = settings::get();
        heading(ui, "Shortcuts", "the tiles on the new tab — drag order with the arrows");
        let mut action: Option<(usize, i32)> = None;
        let w = ui.available_width();
        let (r, _) = ui.allocate_exact_size(vec2(w, cfg.shortcuts.len().max(1) as f32 * 48.0), Sense::hover());
        draw::card(ui.painter(), r);
        for (i, s) in cfg.shortcuts.iter().enumerate() {
            let rr = Rect::from_min_size(pos2(r.min.x, r.min.y + i as f32 * 48.0), vec2(w, 48.0));
            if i > 0 {
                ui.painter().line_segment([pos2(rr.min.x + 16.0, rr.min.y), pos2(rr.max.x - 16.0, rr.min.y)], Stroke::new(1.0, Color32::from_white_alpha(10)));
            }
            draw::site_icon(ui, Rect::from_center_size(pos2(rr.min.x + 30.0, rr.center().y), vec2(28.0, 28.0)), &s.url, &s.name, true, true);
            ui.painter().text(pos2(rr.min.x + 56.0, rr.center().y - 8.0), Align2::LEFT_CENTER, &s.name, FontId::proportional(14.0), t.fg);
            ui.painter().text(pos2(rr.min.x + 56.0, rr.center().y + 10.0), Align2::LEFT_CENTER, draw::trunc(&s.url, 60), FontId::proportional(11.5), t.dim);
            let mut x = rr.max.x - 30.0;
            for (label, d) in [("✕", 0), ("↓", 1), ("↑", -1)] {
                let br = Rect::from_center_size(pos2(x, rr.center().y), vec2(26.0, 26.0));
                let resp = ui.interact(br, Id::new(("scbtn", i, label)), Sense::click());
                if resp.hovered() {
                    ui.painter().rect_filled(br, 8.0, Color32::from_white_alpha(16));
                }
                ui.painter().text(br.center(), Align2::CENTER_CENTER, label, FontId::proportional(13.0), if resp.hovered() { t.fg } else { t.dim });
                if resp.clicked() {
                    action = Some((i, d));
                }
                x -= 30.0;
            }
        }
        if let Some((i, d)) = action {
            settings::update(|s| match d {
                0 => {
                    s.shortcuts.remove(i);
                }
                -1 if i > 0 => s.shortcuts.swap(i, i - 1),
                1 if i + 1 < s.shortcuts.len() => s.shortcuts.swap(i, i + 1),
                _ => {}
            });
        }
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            ui.add(egui::TextEdit::singleline(&mut self.new_sc.0).hint_text("name").desired_width(150.0));
            let r = ui.add(egui::TextEdit::singleline(&mut self.new_sc.1).hint_text("address, e.g. lobste.rs").desired_width(300.0));
            let enter = r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            if (draw::button(ui, "Add", true).clicked() || enter) && !self.new_sc.1.trim().is_empty() {
                let url = crate::ui::to_url_with(&self.new_sc.1, "https://duckduckgo.com/?q=%s");
                let name = if self.new_sc.0.trim().is_empty() { host_of(&url) } else { self.new_sc.0.trim().to_string() };
                settings::update(|s| s.shortcuts.push(Shortcut { name, url }));
                self.new_sc = Default::default();
            }
        });
        if !cfg.shortcuts.is_empty() {
            ui.add_space(6.0);
            if ui.add(egui::Label::new(egui::RichText::new("reset to the default shortcuts").size(12.0).color(t.dim)).sense(Sense::click())).clicked() {
                settings::update(|s| s.shortcuts = settings::default_shortcuts());
            }
        }
        ui.add_space(24.0);
        heading(ui, "On the new tab", "");
        let mut c = cfg.clone();
        if settings_rows(ui, "setntp", [
            ("Clock and greeting", "", &mut c.ntp_clock),
            ("Blocked-tracker counter", "", &mut c.ntp_stats),
        ]) {
            settings::update(|s| {
                s.ntp_clock = c.ntp_clock;
                s.ntp_stats = c.ntp_stats;
            });
        }
        ui.add_space(14.0);
        ui.horizontal(|ui| {
            ui.label("Background");
            let opts = ["aurora", "glow", "plain"];
            let cur = opts.iter().position(|o| *o == cfg.ntp_background).unwrap_or(0);
            if let Some(i) = draw::segmented(ui, "set-bg", &["Aurora", "Glow", "Plain"], cur) {
                settings::update(|s| s.ntp_background = opts[i].into());
            }
        });
    }

    fn set_memory(&mut self, ui: &mut Ui) {
        let t = th();
        let ctx = ui.ctx().clone();
        let cfg = settings::get();
        // live usage, refreshed every 2 s while this is open
        if self.mem_cache.as_ref().is_none_or(|m| m.0.elapsed() > Duration::from_secs(2)) {
            let (tot, parts) = crate::mem::usage();
            self.mem_cache = Some((Instant::now(), tot, parts));
        }
        ctx.request_repaint_after(Duration::from_secs(2));
        let (_, total, parts) = self.mem_cache.clone().unwrap();
        let awake = self.tabs.iter().filter(|t| t.browser.is_some()).count();
        let asleep = self.tabs.iter().filter(|t| t.sleeping()).count();
        heading(ui, "Right now", &format!("{awake} tab{} awake, {asleep} asleep", if awake == 1 { "" } else { "s" }));
        let w = ui.available_width();
        let (r, _) = ui.allocate_exact_size(vec2(w, 110.0), Sense::hover());
        draw::card(ui.painter(), r);
        let shown = draw::glide(&ctx, "mem-total", total as f32, 0.6);
        ui.painter().text(r.min + vec2(20.0, 16.0), Align2::LEFT_TOP, format!("{shown:.0} MB"), FontId::proportional(30.0), t.fg);
        let bar = Rect::from_min_size(r.min + vec2(20.0, 62.0), vec2(w - 40.0, 10.0));
        ui.painter().rect_filled(bar, 5.0, Color32::from_white_alpha(10));
        let cols = [t.accent, t.accent2, Color32::from_rgb(110, 200, 255), Color32::from_rgb(250, 190, 90), Color32::from_rgb(160, 160, 170)];
        let scale = (total.max(1.0) as f32).max(800.0);
        let mut x = bar.min.x;
        let mut lx = r.min.x + 20.0;
        for (i, (name, mb)) in parts.iter().enumerate() {
            let ww = bar.width() * (*mb as f32 / scale);
            ui.painter().rect_filled(Rect::from_min_size(pos2(x, bar.min.y), vec2(ww.max(2.0), 10.0)), 3.0, cols[i % cols.len()]);
            x += ww;
            ui.painter().circle_filled(pos2(lx + 4.0, r.max.y - 18.0), 4.0, cols[i % cols.len()]);
            let g = ui.painter().layout_no_wrap(format!("{name} {mb:.0}"), FontId::proportional(11.5), t.dim);
            let gw = g.size().x;
            ui.painter().galley(pos2(lx + 12.0, r.max.y - 25.0), g, t.dim);
            lx += gw + 28.0;
        }
        ui.add_space(24.0);
        heading(ui, "Memory mode", "");
        let modes = [
            (Memory::Performance, "Performance", "GPU drawing — ~530 MB with 3 tabs loaded"),
            (Memory::Balanced, "Balanced", "CPU drawing — ~520 MB with 3 tabs loaded, ~400 MB once 2 of them sleep (recommended)"),
            (Memory::Saver, "Saver", "one shared process for all sites — ~505 MB, but sites are less isolated from each other"),
        ];
        for (m, name, d) in modes {
            let (r, _) = ui.allocate_exact_size(vec2(w, 56.0), Sense::hover());
            let sel = cfg.memory == m;
            if draw::choice(ui, r, ("setmemm", name), sel).clicked() {
                settings::update(|s| {
                    s.memory = m;
                    s.sleep_minutes = match m {
                        Memory::Performance => 30,
                        Memory::Balanced => 5,
                        Memory::Saver => 1,
                    };
                });
            }
            ui.painter().text(pos2(r.min.x + 20.0, r.center().y - 9.0), Align2::LEFT_CENTER, name, FontId::proportional(14.5), t.fg);
            ui.painter().text(pos2(r.min.x + 20.0, r.center().y + 10.0), Align2::LEFT_CENTER, d, FontId::proportional(12.0), t.dim);
            draw::tick_badge(ui.painter(), pos2(r.max.x - 22.0, r.center().y), draw::anim(ui.ctx(), ("setmemt", name), sel, 0.2));
            ui.add_space(6.0);
        }
        if cfg.memory != settings::started_memory() {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("applies after a restart").color(t.accent));
                if draw::button(ui, "Restart weep now", true).clicked() {
                    self.restart = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            });
        }
        ui.add_space(20.0);
        heading(ui, "Sleeping tabs", "tabs you haven't looked at for a while give their memory back and reload when you open them");
        ui.horizontal(|ui| {
            ui.label("Sleep after");
            let mins = [1u32, 5, 15, 30, 0];
            let cur = mins.iter().position(|m| *m == cfg.sleep_minutes).unwrap_or(1);
            if let Some(i) = draw::segmented(ui, "set-sleep", &["1 min", "5 min", "15 min", "30 min", "never"], cur) {
                settings::update(|s| s.sleep_minutes = mins[i]);
            }
        });
        ui.add_space(10.0);
        if awake > 1 && draw::button(ui, "Put all background tabs to sleep now", false).clicked() {
            self.sleep_now = true;
            self.toast("Background tabs are going to sleep");
        }
    }

    fn set_about(&mut self, ui: &mut Ui) {
        let t = th();
        let ctx = ui.ctx().clone();
        let logo = self.icon_texture.get_or_insert_with(|| {
            let img = image::load_from_memory(include_bytes!("../../../assets/weep-256.png")).map(|i| i.to_rgba8()).unwrap_or_default();
            ctx.load_texture("weep-logo-about", egui::ColorImage::from_rgba_unmultiplied([img.width() as usize, img.height() as usize], img.as_raw()), egui::TextureOptions::LINEAR)
        });
        ui.horizontal(|ui| {
            let (r, _) = ui.allocate_exact_size(vec2(84.0, 84.0), Sense::hover());
            ui.painter().image(logo.id(), r, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
            ui.add_space(10.0);
            ui.vertical(|ui| {
                ui.add_space(12.0);
                ui.label(egui::RichText::new("weep").size(26.0).strong());
                ui.label(egui::RichText::new(format!("version {}  ·  Chromium {} (via CEF)  ·  {} block rules", env!("CARGO_PKG_VERSION"), crate::CHROMIUM, block::rule_count())).color(t.dim));
            });
        });
        ui.add_space(20.0);
        ui.horizontal(|ui| {
            if draw::button(ui, "Run the setup again", true).clicked() {
                self.navigate(":wizard");
            }
            ui.add_space(8.0);
            if draw::button(ui, "Open weep's data folder", false).clicked() {
                let _ = std::process::Command::new("xdg-open").arg(crate::data_dir()).spawn();
            }
        });
        ui.add_space(24.0);
        heading(ui, "Commands", "type them in the address bar");
        for (c, d) in crate::ui::COMMANDS {
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(*c).monospace().color(t.accent));
                ui.add_space(8.0);
                ui.label(egui::RichText::new(*d).color(t.dim));
            });
        }
        ui.add_space(20.0);
        heading(ui, "Keys", "");
        for (k, d) in [
            ("Ctrl T / Ctrl W", "new tab / close tab"),
            ("Ctrl Shift T", "reopen closed tab"),
            ("Ctrl Shift N", "private tab"),
            ("Ctrl L", "address bar"),
            ("Ctrl D", "bookmark"),
            ("Ctrl H / Ctrl J", "history / downloads"),
            ("Ctrl ,", "settings"),
            ("Ctrl F", "find in page"),
            ("Ctrl + − 0", "zoom"),
            ("Ctrl Tab / Ctrl 1…9", "switch tabs"),
            ("Alt ← →", "back / forward"),
            ("F11", "full screen"),
        ] {
            ui.horizontal(|ui| {
                let (r, _) = ui.allocate_exact_size(vec2(170.0, 24.0), Sense::hover());
                ui.painter().text(r.left_center(), Align2::LEFT_CENTER, k, FontId::monospace(12.5), t.fg);
                ui.label(egui::RichText::new(d).color(t.dim));
            });
        }
    }

    fn history_page(&mut self, ui: &mut Ui, rect: Rect) {
        let t = th();
        let enabled = settings::with(|s| s.history);
        let sub = if enabled { format!("{} pages — kept only on this computer", self.store.history.len()) } else { "history is off (Settings → Privacy)".into() };
        let mut open = None;
        let mut forget = None;
        let mut clear = false;
        let today = local(crate::store::now()).days;
        let q = &mut self.hist_query;
        let hist = &self.store.history;
        Self::page_column(ui, rect, "History", &sub, |ui| {
            ui.horizontal(|ui| {
                ui.add(egui::TextEdit::singleline(q).hint_text("search history").desired_width(300.0));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if !hist.is_empty() && draw::button(ui, "Clear history", false).clicked() {
                        clear = true;
                    }
                });
            });
            ui.add_space(12.0);
            let ql = q.to_lowercase();
            let mut last_day = String::new();
            let mut shown = 0;
            for v in hist.iter() {
                if !ql.is_empty() && !v.url.to_lowercase().contains(&ql) && !v.title.to_lowercase().contains(&ql) {
                    continue;
                }
                shown += 1;
                if shown > 400 {
                    break;
                }
                let l = local(v.last);
                let d = day_label(&l, today);
                if d != last_day {
                    ui.add_space(10.0);
                    ui.label(egui::RichText::new(&d).size(13.0).strong().color(t.dim));
                    ui.add_space(4.0);
                    last_day = d;
                }
                if let Some(a) = link_row(ui, &v.url, &v.title, &format!("{:02}:{:02}", l.hour, l.min)) {
                    if a { open = Some(v.url.clone()) } else { forget = Some(v.url.clone()) }
                }
            }
            if shown == 0 {
                ui.label(egui::RichText::new("nothing here").color(t.dim));
            }
        });
        if clear {
            self.store.clear_history();
            self.toast("History cleared");
        }
        if let Some(u) = forget {
            self.store.forget(&u);
        }
        if let Some(u) = open {
            self.navigate(&u);
        }
    }

    fn bookmarks_page(&mut self, ui: &mut Ui, rect: Rect) {
        let t = th();
        let sub = format!("{} bookmarks — star a page with Ctrl+D", self.store.bookmarks.len());
        let mut open = None;
        let mut remove = None;
        let marks = &self.store.bookmarks;
        Self::page_column(ui, rect, "Bookmarks", &sub, |ui| {
            for b in marks {
                if let Some(a) = link_row(ui, &b.url, &b.title, "") {
                    if a { open = Some(b.url.clone()) } else { remove = Some(b.url.clone()) }
                }
            }
            if marks.is_empty() {
                ui.label(egui::RichText::new("no bookmarks yet").color(t.dim));
            }
        });
        if let Some(u) = remove {
            self.store.remove_bookmark(&u);
            self.store.save();
        }
        if let Some(u) = open {
            self.navigate(&u);
        }
    }

    fn downloads_page(&mut self, ui: &mut Ui, rect: Rect) {
        let t = th();
        let dir = crate::engine::downloads_dir();
        let downloads = &self.downloads;
        Self::page_column(ui, rect, "Downloads", &format!("saved to {}", dir.display()), |ui| {
            if draw::button(ui, "Open folder", false).clicked() {
                let _ = std::process::Command::new("xdg-open").arg(&dir).spawn();
            }
            ui.add_space(12.0);
            for d in downloads {
                download_row(ui, d, ui.available_width());
            }
            if downloads.is_empty() {
                ui.label(egui::RichText::new("nothing downloaded since weep started").color(t.dim));
            }
        });
    }
}

fn heading(ui: &mut Ui, title: &str, sub: &str) {
    let t = th();
    ui.label(egui::RichText::new(title).size(15.5).strong().color(t.fg));
    if !sub.is_empty() {
        ui.label(egui::RichText::new(sub).size(12.5).color(t.dim));
    }
    ui.add_space(10.0);
}

/// Appearance has no state of its own.
fn set_look(ui: &mut Ui) {
    let t = th();
    let cfg = settings::get();
    heading(ui, "Accent", "\"crywm\" follows your crywm theme");
    ui.horizontal_wrapped(|ui| {
        for (val, name) in ACCENTS {
            let col = if *val == "crywm" { cry_shell::style::theme().accent } else { cry_shell::style::c32(val) };
            let (r, resp) = ui.allocate_exact_size(vec2(62.0, 62.0), Sense::click());
            let sel = cfg.accent == *val;
            let k = draw::anim(ui.ctx(), ("setacc", *val), sel, 0.2);
            let h = draw::anim(ui.ctx(), ("setacch", *val), resp.hovered(), 0.15);
            let c = r.center() - vec2(0.0, 8.0);
            ui.painter().circle_filled(c, 15.0 + 2.0 * h, col);
            ui.painter().circle_stroke(c, 20.0 + 2.0 * h, Stroke::new(2.0 * k, col.gamma_multiply(k)));
            ui.painter().text(pos2(r.center().x, r.max.y - 4.0), Align2::CENTER_BOTTOM, *name, FontId::proportional(11.0), if sel { t.fg } else { t.dim });
            if resp.clicked() {
                settings::update(|s| s.accent = val.to_string());
            }
        }
    });
    ui.add_space(24.0);
    heading(ui, "Layout", "");
    ui.horizontal(|ui| {
        ui.label("Size");
        if let Some(i) = draw::segmented(ui, "set-dens", &["Comfortable", "Compact"], cfg.compact as usize) {
            settings::update(|s| s.compact = i == 1);
        }
    });
    ui.add_space(14.0);
    let mut c = cfg.clone();
    if settings_rows(ui, "setlook", [("Animations", "tabs glide, menus fade, the new tab drifts", &mut c.motion)]) {
        settings::update(|s| s.motion = c.motion);
    }
}

/// A history / bookmark row. Some(true) = open, Some(false) = remove.
fn link_row(ui: &mut Ui, url: &str, title: &str, right: &str) -> Option<bool> {
    let t = th();
    let w = ui.available_width();
    let (r, resp) = ui.allocate_exact_size(vec2(w, 40.0), Sense::click());
    let h = draw::anim(ui.ctx(), ("lr", url), resp.hovered(), 0.1);
    if h > 0.0 {
        ui.painter().rect_filled(r, 10.0, Color32::from_white_alpha((10.0 * h) as u8));
    }
    draw::site_icon(ui, Rect::from_center_size(pos2(r.min.x + 20.0, r.center().y), vec2(18.0, 18.0)), url, title, false, false);
    let p = ui.painter();
    let font = FontId::proportional(13.5);
    let tt = if title.is_empty() { host_of(url) } else { title.to_string() };
    let tg = draw::fit(p, &tt, &font, w * 0.5);
    let tw = p.layout_no_wrap(tg.clone(), font.clone(), t.fg).size().x;
    p.text(pos2(r.min.x + 42.0, r.center().y), Align2::LEFT_CENTER, tg, font, t.fg);
    let room = w - 42.0 - tw - 120.0;
    if room > 30.0 {
        p.text(pos2(r.min.x + 54.0 + tw, r.center().y), Align2::LEFT_CENTER, draw::fit(p, &host_of(url), &FontId::proportional(12.0), room), FontId::proportional(12.0), t.dim);
    }
    let mut out = None;
    if h > 0.3 {
        let xr = Rect::from_center_size(pos2(r.max.x - 18.0, r.center().y), vec2(24.0, 24.0));
        let xresp = ui.interact(xr, Id::new(("lrx", url)), Sense::click());
        if xresp.hovered() {
            ui.painter().circle_filled(xr.center(), 11.0, Color32::from_white_alpha(20));
        }
        draw::cross(ui.painter(), xr.shrink(7.5), t.dim, 1.4);
        if xresp.clicked() {
            out = Some(false);
        }
    } else if !right.is_empty() {
        ui.painter().text(pos2(r.max.x - 12.0, r.center().y), Align2::RIGHT_CENTER, right, FontId::proportional(12.0), t.dim);
    }
    if resp.clicked() && out.is_none() {
        out = Some(true);
    }
    if resp.middle_clicked() {
        out = Some(true);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn calendar() {
        // 2026-12-08 13:45 was a Tuesday
        let l = civil(1796737500);
        assert_eq!((l.year, l.month, l.day, l.hour, l.min, l.weekday), (2026, 12, 8, 13, 45, 2));
        let l = civil(951782400); // 2000-02-29
        assert_eq!((l.year, l.month, l.day), (2000, 2, 29));
    }
}
