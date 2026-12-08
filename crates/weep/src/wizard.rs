#![allow(deprecated)]
//! First-start setup wizard (and `:wizard` later): search engine, privacy,
//! shortcuts, looks, memory, then a quick tour of the keys.

use crate::{
    draw::{self, th},
    settings::{self, Memory, Settings, Shortcut, ACCENTS, ENGINES, POPULAR},
};
use egui::{pos2, vec2, Align, Align2, Color32, FontId, Id, Layout, Rect, Sense, Stroke, StrokeKind, Ui, UiBuilder};

const STEPS: [&str; 7] = ["Welcome", "Search", "Privacy", "Shortcuts", "Look", "Memory", "Ready"];

pub struct Wizard {
    step: usize,
    dir: f32,
    draft: Settings,
    custom: String,
    logo: Option<egui::TextureHandle>,
}

pub enum Out {
    Stay,
    Done { restart: bool },
}

impl Wizard {
    pub fn new() -> Wizard {
        let draft = settings::get();
        let step = std::env::var("WEEP_WIZARD_STEP").ok().and_then(|s| s.parse().ok()).unwrap_or(0usize).min(STEPS.len() - 1);
        Wizard { step, dir: 1.0, custom: draft.custom_search.clone(), draft, logo: None }
    }

    /// Straight to the "things worth knowing" page (`:help`).
    pub fn jump_to_tour(&mut self) {
        self.step = STEPS.len() - 1;
    }

    fn go(&mut self, ctx: &egui::Context, to: usize) {
        self.dir = if to > self.step { 1.0 } else { -1.0 };
        self.step = to.min(STEPS.len() - 1);
        draw::replay(ctx, ("wiz-step", self.step));
    }

    fn finish(&mut self, restart: bool) -> Out {
        let mut d = self.draft.clone();
        d.wizard_done = true;
        if d.engine == "custom" {
            d.custom_search = self.custom.trim().to_string();
            if !d.custom_search.contains("%s") {
                d.engine = "ddg".into();
            }
        }
        settings::update(|s| *s = d);
        Out::Done { restart }
    }

    pub fn show(&mut self, ui: &mut Ui, full: Rect) -> Out {
        let t = th();
        let ctx = ui.ctx().clone();
        let p = ui.painter().clone();
        p.rect_filled(full, 0.0, draw::BG);
        let time = ctx.input(|i| i.time) as f32;
        if self.draft.motion {
            draw::aurora(&p.with_clip_rect(full), full, time, t.accent, t.accent2);
            ctx.request_repaint_after(std::time::Duration::from_millis(33));
        }

        // the window, entering with a little rise
        let enter = draw::ease_out(draw::age(&ctx, "wiz-open") / 0.5);
        let w = 760.0f32.min(full.width() - 40.0);
        let h = 600.0f32.min(full.height() - 40.0);
        let panel = Rect::from_center_size(full.center() + vec2(0.0, (1.0 - enter) * 24.0), vec2(w, h));
        let pa = p.clone().with_clip_rect(full);
        for i in 1..=8 {
            pa.rect_filled(panel.expand(i as f32 * 2.5).translate(vec2(0.0, 6.0)), 22.0 + i as f32 * 2.5, Color32::from_black_alpha((14.0 * enter) as u8));
        }
        pa.rect_filled(panel, 22.0, Color32::from_rgba_unmultiplied(18, 18, 24, (250.0 * enter) as u8));
        pa.rect_stroke(panel, 22.0, Stroke::new(1.0, Color32::from_white_alpha((20.0 * enter) as u8)), StrokeKind::Inside);

        // step content slides in
        let k = draw::ease_out(draw::age(&ctx, ("wiz-step", self.step)) / 0.35);
        let body = Rect::from_min_max(panel.min + vec2(44.0, 40.0), panel.max - vec2(44.0, 86.0));
        let shifted = body.translate(vec2((1.0 - k) * 40.0 * self.dir, 0.0));
        let mut child = ui.new_child(UiBuilder::new().max_rect(shifted).layout(Layout::top_down(Align::Min)));
        child.set_opacity(k * enter);
        child.set_clip_rect(body.expand2(vec2(30.0, 10.0)));
        let mut out = Out::Stay;
        match self.step {
            0 => {
                if self.welcome(&mut child) {
                    out = self.finish(false);
                }
            }
            1 => self.search(&mut child),
            2 => self.privacy(&mut child),
            3 => self.shortcuts(&mut child),
            4 => self.look(&mut child),
            5 => self.memory(&mut child),
            _ => {
                if let Some(r) = self.ready(&mut child) {
                    out = self.finish(r);
                }
            }
        }
        if matches!(out, Out::Done { .. }) {
            return out;
        }

        // footer: progress + back / next
        let foot = Rect::from_min_max(pos2(panel.min.x + 44.0, panel.max.y - 70.0), pos2(panel.max.x - 44.0, panel.max.y - 26.0));
        let mut x = foot.min.x;
        for i in 0..STEPS.len() {
            let on = i == self.step;
            let done = i < self.step;
            let wdot = draw::glide(&ctx, ("wizdot", i), if on { 26.0 } else { 8.0 }, 0.25);
            let col = if on { t.accent } else if done { t.accent.gamma_multiply(0.5) } else { Color32::from_white_alpha(30) };
            p.rect_filled(Rect::from_min_size(pos2(x, foot.center().y - 4.0), vec2(wdot, 8.0)), 4.0, col);
            x += wdot + 7.0;
        }
        p.text(pos2(x + 8.0, foot.center().y), Align2::LEFT_CENTER, STEPS[self.step], FontId::proportional(12.5), t.dim);
        let mut fui = ui.new_child(UiBuilder::new().max_rect(foot).layout(Layout::right_to_left(Align::Center)));
        if self.step > 0 && self.step < STEPS.len() - 1 {
            let next = draw::button(&mut fui, "Continue", true);
            fui.add_space(10.0);
            let back = draw::button(&mut fui, "Back", false);
            if next.clicked() || ctx.input(|i| i.key_pressed(egui::Key::Enter)) {
                self.go(&ctx, self.step + 1);
            } else if back.clicked() {
                self.go(&ctx, self.step - 1);
            }
        } else if self.step == STEPS.len() - 1 && draw::button(&mut fui, "Back", false).clicked() {
            self.go(&ctx, self.step - 1);
        }
        out
    }

    // ───────────── steps ─────────────

    fn title(ui: &mut Ui, big: &str, small: &str) {
        let t = th();
        ui.label(egui::RichText::new(big).size(30.0).strong().color(t.fg));
        ui.add_space(4.0);
        ui.label(egui::RichText::new(small).size(14.5).color(t.dim));
        ui.add_space(22.0);
    }

    fn welcome(&mut self, ui: &mut Ui) -> bool {
        let t = th();
        let ctx = ui.ctx().clone();
        let logo = self.logo.get_or_insert_with(|| {
            let img = image::load_from_memory(include_bytes!("../../../assets/weep-256.png")).map(|i| i.to_rgba8()).unwrap_or_default();
            ctx.load_texture("weep-logo", egui::ColorImage::from_rgba_unmultiplied([img.width() as usize, img.height() as usize], img.as_raw()), egui::TextureOptions::LINEAR)
        });
        let r = ui.max_rect();
        let bob = (ctx.input(|i| i.time) as f32 * 1.6).sin() * if self.draft.motion { 4.0 } else { 0.0 };
        let pop = draw::ease_out(draw::age(&ctx, "wiz-logo") / 0.7);
        let lr = Rect::from_center_size(pos2(r.center().x, r.min.y + 90.0 + bob), vec2(132.0, 132.0) * (0.7 + 0.3 * pop));
        ui.painter().circle_filled(lr.center(), 80.0, t.accent.gamma_multiply(0.08 * pop));
        ui.painter().image(logo.id(), lr, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE.gamma_multiply(pop));
        ui.add_space(196.0);
        ui.vertical_centered(|ui| {
            ui.label(egui::RichText::new("Welcome to weep").size(34.0).strong().color(t.fg));
            ui.add_space(6.0);
            ui.label(egui::RichText::new("a fast, private browser made for crywm").size(15.0).color(t.dim));
            ui.add_space(26.0);
            ui.label(egui::RichText::new("What should weep call you?  (optional)").size(13.0).color(t.dim));
            ui.add_space(6.0);
            let (fr, _) = ui.allocate_exact_size(vec2(300.0, 40.0), Sense::hover());
            ui.painter().rect_filled(fr, 20.0, draw::FIELD);
            ui.painter().rect_stroke(fr, 20.0, Stroke::new(1.0, Color32::from_white_alpha(20)), StrokeKind::Inside);
            let mut c = ui.new_child(UiBuilder::new().max_rect(fr.shrink2(vec2(18.0, 0.0))).layout(Layout::left_to_right(Align::Center)));
            c.add(egui::TextEdit::singleline(&mut self.draft.name).id(Id::new("wiz-name")).frame(egui::Frame::NONE).font(FontId::proportional(15.0)).hint_text("your name").desired_width(264.0).horizontal_align(Align::Center));
            ui.add_space(28.0);
        });
        let mut skip = false;
        ui.vertical_centered(|ui| {
            if draw::button(ui, "Let's set it up  →", true).clicked() {
                self.go(&ctx, 1);
            }
            ui.add_space(10.0);
            let s = ui.add(egui::Label::new(egui::RichText::new("skip — use the private defaults").size(12.5).color(t.dim)).sense(Sense::click()));
            if s.hovered() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            skip = s.clicked();
        });
        skip
    }

    fn search(&mut self, ui: &mut Ui) {
        let t = th();
        Self::title(ui, "Pick your search engine", "Used when you type words instead of an address. Change it any time in :settings.");
        let r = ui.max_rect();
        let top = ui.cursor().min.y;
        let cols = 4;
        let gap = 12.0;
        let cw = (r.width() - gap * (cols - 1) as f32) / cols as f32;
        let ch = 112.0;
        for (i, e) in ENGINES.iter().enumerate() {
            let cr = Rect::from_min_size(pos2(r.min.x + (i % cols) as f32 * (cw + gap), top + (i / cols) as f32 * (ch + gap)), vec2(cw, ch));
            let sel = self.draft.engine == e.id;
            let resp = draw::choice(ui, cr, ("eng", e.id), sel);
            let p = ui.painter();
            draw::site_icon(ui, Rect::from_min_size(cr.min + vec2(14.0, 14.0), vec2(30.0, 30.0)), &format!("https://{}", e.host), e.name, false, true);
            p.text(cr.min + vec2(14.0, 56.0), Align2::LEFT_TOP, e.name, FontId::proportional(14.5), t.fg);
            p.text(cr.min + vec2(14.0, 76.0), Align2::LEFT_TOP, draw::trunc(e.blurb, 30), FontId::proportional(11.5), t.dim);
            // privacy meter
            for k in 0..3 {
                let on = k < e.privacy;
                let col = if on { if e.privacy == 3 { Color32::from_rgb(110, 220, 150) } else { Color32::from_rgb(240, 200, 90) } } else { Color32::from_white_alpha(25) };
                p.rect_filled(Rect::from_min_size(pos2(cr.max.x - 44.0 + k as f32 * 10.0, cr.min.y + 20.0), vec2(7.0, 7.0)), 2.0, col);
            }
            draw::tick_badge(p, pos2(cr.max.x - 16.0, cr.max.y - 16.0), draw::anim(ui.ctx(), ("engtick", e.id), sel, 0.2));
            if resp.clicked() {
                self.draft.engine = e.id.into();
            }
        }
        let rows = ENGINES.len().div_ceil(cols);
        ui.advance_cursor_after_rect(Rect::from_min_size(pos2(r.min.x, top), vec2(r.width(), rows as f32 * (ch + gap))));
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            let sel = self.draft.engine == "custom";
            let mut on = sel;
            if draw::toggle(ui, "custom-eng", &mut on) {
                self.draft.engine = if on { "custom".into() } else { "ddg".into() };
            }
            ui.add_space(6.0);
            ui.label(egui::RichText::new("my own:").color(t.dim));
            let r = ui.add(egui::TextEdit::singleline(&mut self.custom).hint_text("https://search.example/?q=%s").desired_width(360.0));
            if r.changed() && !self.custom.is_empty() {
                self.draft.engine = "custom".into();
            }
        });
    }

    fn privacy(&mut self, ui: &mut Ui) {
        Self::title(ui, "Your privacy", "weep starts strict. Loosen anything that gets in your way — the shield in the toolbar can also switch blocking off per site.");
        let d = &mut self.draft;
        let rows: [(&str, &str, &mut bool); 6] = [
            ("Block ads & trackers", "EasyList + EasyPrivacy, ~97,000 rules", &mut d.block_ads),
            ("Block third-party cookies", "sites can't follow you across the web", &mut d.block_third_party_cookies),
            ("HTTPS only", "asks before opening an unencrypted page", &mut d.https_only),
            ("Send Do Not Track", "a polite request; some sites honour it", &mut d.do_not_track),
            ("Keep history", "only on this computer, used for address-bar suggestions", &mut d.history),
            ("Clear everything on exit", "cookies, cache and history are wiped when weep closes", &mut d.clear_on_exit),
        ];
        settings_rows(ui, "wizp", rows);
        ui.add_space(14.0);
        let t = th();
        ui.label(egui::RichText::new("Always on: no telemetry, no crash reports, no Google sync, WebRTC can't leak your IP, private tabs with Ctrl+Shift+N.").size(12.5).color(t.dim));
    }

    fn shortcuts(&mut self, ui: &mut Ui) {
        let t = th();
        Self::title(ui, "Your new-tab shortcuts", "Pick the sites you open most. Their icons ship with weep — ones you add later come once, straight from that site.");
        let r = ui.max_rect();
        let top = ui.cursor().min.y;
        let cols = 4;
        let gap = 10.0;
        let cw = (r.width() - gap * (cols - 1) as f32) / cols as f32;
        let ch = 54.0;
        for (i, (name, url)) in POPULAR.iter().enumerate() {
            let cr = Rect::from_min_size(pos2(r.min.x + (i % cols) as f32 * (cw + gap), top + (i / cols) as f32 * (ch + gap)), vec2(cw, ch));
            let sel = self.draft.shortcuts.iter().any(|s| s.url == *url);
            let resp = draw::choice(ui, cr, ("sc", *url), sel);
            draw::site_icon(ui, Rect::from_min_size(cr.min + vec2(12.0, 12.0), vec2(30.0, 30.0)), url, name, false, true);
            ui.painter().text(pos2(cr.min.x + 52.0, cr.center().y), Align2::LEFT_CENTER, *name, FontId::proportional(13.5), t.fg);
            draw::tick_badge(ui.painter(), pos2(cr.max.x - 16.0, cr.center().y), draw::anim(ui.ctx(), ("sctick", *url), sel, 0.2));
            if resp.clicked() {
                if sel {
                    self.draft.shortcuts.retain(|s| s.url != *url);
                } else {
                    self.draft.shortcuts.push(Shortcut { name: name.to_string(), url: url.to_string() });
                }
            }
        }
        let rows = POPULAR.len().div_ceil(cols);
        ui.advance_cursor_after_rect(Rect::from_min_size(pos2(r.min.x, top), vec2(r.width(), rows as f32 * (ch + gap))));
        ui.add_space(6.0);
        ui.label(egui::RichText::new(format!("{} picked · add your own later in :settings", self.draft.shortcuts.len())).size(12.5).color(t.dim));
    }

    fn look(&mut self, ui: &mut Ui) {
        let t = th();
        Self::title(ui, "Make it yours", "Pick an accent and how roomy weep feels.");
        ui.label(egui::RichText::new("Accent").size(13.0).color(t.dim));
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            for (val, name) in ACCENTS {
                let col = if *val == "crywm" { cry_shell::style::theme().accent } else { cry_shell::style::c32(val) };
                let (r, resp) = ui.allocate_exact_size(vec2(64.0, 64.0), Sense::click());
                let sel = self.draft.accent == *val;
                let k = draw::anim(ui.ctx(), ("acc", *val), sel, 0.2);
                let h = draw::anim(ui.ctx(), ("acch", *val), resp.hovered(), 0.15);
                let c = r.center() - vec2(0.0, 8.0);
                ui.painter().circle_filled(c, 16.0 + 2.0 * h, col);
                if *val == "crywm" {
                    ui.painter().circle_filled(c, 7.0, cry_shell::style::theme().accent2);
                }
                ui.painter().circle_stroke(c, 21.0 + 2.0 * h, Stroke::new(2.0 * k, col.gamma_multiply(k)));
                ui.painter().text(pos2(r.center().x, r.max.y - 4.0), Align2::CENTER_BOTTOM, *name, FontId::proportional(11.0), if sel { t.fg } else { t.dim });
                if resp.clicked() {
                    self.draft.accent = val.to_string();
                    settings::update(|s| s.accent = val.to_string()); // preview live
                }
                ui.add_space(4.0);
            }
        });
        ui.add_space(22.0);
        let row = |ui: &mut Ui, label: &str, add: &mut dyn FnMut(&mut Ui)| {
            ui.horizontal(|ui| {
                ui.set_min_height(36.0);
                ui.label(egui::RichText::new(label).size(14.5));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| add(ui));
            });
            ui.add_space(8.0);
        };
        let d = &mut self.draft;
        row(ui, "Size", &mut |ui| {
            if let Some(i) = draw::segmented(ui, "wiz-dens", &["Comfortable", "Compact"], d.compact as usize) {
                d.compact = i == 1;
            }
        });
        row(ui, "New-tab background", &mut |ui| {
            let opts = ["aurora", "glow", "plain"];
            let cur = opts.iter().position(|o| *o == d.ntp_background).unwrap_or(0);
            if let Some(i) = draw::segmented(ui, "wiz-bg", &["Aurora", "Glow", "Plain"], cur) {
                d.ntp_background = opts[i].into();
            }
        });
        row(ui, "Animations", &mut |ui| {
            if draw::toggle(ui, "wiz-motion", &mut d.motion) {
                let m = d.motion;
                settings::update(|s| s.motion = m);
            }
        });
        row(ui, "Clock on the new tab", &mut |ui| {
            draw::toggle(ui, "wiz-clock", &mut d.ntp_clock);
        });
    }

    fn memory(&mut self, ui: &mut Ui) {
        let t = th();
        Self::title(ui, "Memory", "How weep trades RAM against speed. Measured in weep's window with Wikipedia, GitHub and DuckDuckGo loaded.");
        let r = ui.max_rect();
        let top = ui.cursor().min.y;
        let opts = [
            (Memory::Performance, "Performance", "~530 MB", "GPU drawing; background tabs stay loaded for 30 min", 30),
            (Memory::Balanced, "Balanced", "~520 MB", "CPU drawing; tabs you leave alone sleep after 5 min — ~400 MB once they do", 5),
            (Memory::Saver, "Saver", "~505 MB", "+ one shared process for all sites — less isolation between them; sleep after 1 min", 1),
        ];
        let gap = 12.0;
        let cw = (r.width() - gap * 2.0) / 3.0;
        for (i, (m, name, ram, blurb, sleep)) in opts.iter().enumerate() {
            let cr = Rect::from_min_size(pos2(r.min.x + i as f32 * (cw + gap), top), vec2(cw, 176.0));
            let sel = self.draft.memory == *m;
            let resp = draw::choice(ui, cr, ("mem", i), sel);
            let p = ui.painter();
            p.text(cr.min + vec2(16.0, 16.0), Align2::LEFT_TOP, *name, FontId::proportional(16.0), t.fg);
            if *m == Memory::Balanced {
                let g = p.layout_no_wrap("recommended".into(), FontId::proportional(10.5), t.accent);
                let br = Rect::from_min_size(pos2(cr.max.x - g.size().x - 26.0, cr.min.y + 16.0), g.size() + vec2(12.0, 6.0));
                p.rect_filled(br, 8.0, t.accent.gamma_multiply(0.18));
                p.galley(br.min + vec2(6.0, 3.0), g, t.accent);
            }
            p.text(cr.min + vec2(16.0, 44.0), Align2::LEFT_TOP, *ram, FontId::proportional(24.0), if sel { t.accent } else { t.fg });
            p.text(cr.min + vec2(16.0, 76.0), Align2::LEFT_TOP, "3 tabs, all loaded", FontId::proportional(11.0), t.dim);
            let g = p.layout(blurb.to_string(), FontId::proportional(12.0), t.dim, cw - 32.0);
            p.galley(cr.min + vec2(16.0, 100.0), g, t.dim);
            draw::tick_badge(p, pos2(cr.max.x - 16.0, cr.max.y - 16.0), draw::anim(ui.ctx(), ("memtick", i), sel, 0.2));
            if resp.clicked() {
                self.draft.memory = *m;
                self.draft.sleep_minutes = *sleep;
            }
        }
        ui.advance_cursor_after_rect(Rect::from_min_size(pos2(r.min.x, top), vec2(r.width(), 176.0)));
        ui.add_space(20.0);
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new("Put background tabs to sleep after").size(14.0));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let mins = [1u32, 5, 15, 30, 0];
                let cur = mins.iter().position(|m| *m == self.draft.sleep_minutes).unwrap_or(1);
                if let Some(i) = draw::segmented(ui, "wiz-sleep", &["1 min", "5 min", "15 min", "30 min", "never"], cur) {
                    self.draft.sleep_minutes = mins[i];
                }
            });
        });
        ui.add_space(10.0);
        ui.label(egui::RichText::new("A sleeping tab keeps its place and reloads when you open it. Private tabs never sleep.").size(12.5).color(t.dim));
    }

    /// Some(restart?) when finished.
    fn ready(&mut self, ui: &mut Ui) -> Option<bool> {
        let t = th();
        let hi = if self.draft.name.trim().is_empty() { "You're all set".to_string() } else { format!("You're all set, {}", self.draft.name.trim()) };
        Self::title(ui, &hi, "A few things worth knowing:");
        let tips: [(&str, &str); 8] = [
            ("Ctrl L", "jump to the address bar — type words to search, or a command:"),
            (":settings", "every option lives here (also :history, :bookmarks, :downloads, :about)"),
            ("Ctrl T", "new tab   ·   Ctrl Shift T brings back the one you closed"),
            ("Ctrl Shift N", "private tab: nothing it does is kept"),
            ("Ctrl D", "bookmark this page — bookmarks come up as you type"),
            ("Ctrl F", "find in page   ·   Ctrl + / − zoom"),
            ("shield", "shows what was blocked; turn blocking off for a broken site"),
            ("right-click a tab", "pin, mute, duplicate, close others"),
        ];
        for (k, what) in tips {
            ui.horizontal(|ui| {
                ui.set_min_height(30.0);
                let g = ui.painter().layout_no_wrap(k.to_string(), FontId::monospace(12.5), t.fg);
                let (r, _) = ui.allocate_exact_size(vec2(150.0, 26.0), Sense::hover());
                let kr = Rect::from_min_size(r.min + vec2(0.0, 2.0), g.size() + vec2(16.0, 8.0));
                ui.painter().rect_filled(kr, 6.0, Color32::from_white_alpha(14));
                ui.painter().rect_stroke(kr, 6.0, Stroke::new(1.0, Color32::from_white_alpha(22)), StrokeKind::Inside);
                ui.painter().galley(kr.min + vec2(8.0, 4.0), g, t.fg);
                ui.label(egui::RichText::new(what).size(13.5).color(t.dim));
            });
        }
        ui.add_space(18.0);
        let restart = self.draft.memory != settings::started_memory();
        let mut out = None;
        ui.horizontal(|ui| {
            if restart {
                if draw::button(ui, "Restart weep & start browsing", true).clicked() {
                    out = Some(true);
                }
                ui.add_space(8.0);
                if draw::button(ui, "Later", false).clicked() {
                    out = Some(false);
                }
                ui.add_space(10.0);
                ui.label(egui::RichText::new("the memory mode applies after a restart").size(12.0).color(t.dim));
            } else if draw::button(ui, "Start browsing  →", true).clicked() {
                out = Some(false);
            }
        });
        out
    }
}

/// Rows of (title, description, switch) in a card — wizard and :settings.
pub fn settings_rows<'a>(ui: &mut Ui, id: &str, rows: impl IntoIterator<Item = (&'a str, &'a str, &'a mut bool)>) -> bool {
    let t = th();
    let rows: Vec<_> = rows.into_iter().collect();
    let n = rows.len();
    let w = ui.available_width();
    let row_h = 58.0;
    let (r, _) = ui.allocate_exact_size(vec2(w, n as f32 * row_h), Sense::hover());
    draw::card(ui.painter(), r);
    let mut changed = false;
    for (i, (title, desc, val)) in rows.into_iter().enumerate() {
        let rr = Rect::from_min_size(pos2(r.min.x, r.min.y + i as f32 * row_h), vec2(w, row_h));
        if i > 0 {
            ui.painter().line_segment([pos2(rr.min.x + 18.0, rr.min.y), pos2(rr.max.x - 18.0, rr.min.y)], Stroke::new(1.0, Color32::from_white_alpha(10)));
        }
        ui.painter().text(pos2(rr.min.x + 18.0, rr.center().y - 9.0), Align2::LEFT_CENTER, title, FontId::proportional(14.5), t.fg);
        ui.painter().text(pos2(rr.min.x + 18.0, rr.center().y + 11.0), Align2::LEFT_CENTER, desc, FontId::proportional(12.0), t.dim);
        let mut c = ui.new_child(UiBuilder::new().max_rect(Rect::from_min_max(pos2(rr.max.x - 70.0, rr.min.y), pos2(rr.max.x - 16.0, rr.max.y))).layout(Layout::right_to_left(Align::Center)));
        if draw::toggle(&mut c, (id, i), val) {
            changed = true;
        }
    }
    changed
}
