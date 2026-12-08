//! cry-launcher — mod+d. Type to search apps; "=2^10" calculates; ">htop" runs a
//! command (">>htop" in a terminal). Enter launches, Esc closes, press mod+d again to toggle.
//! Config: ~/.config/crywm/launcher.toml

mod plugins;

use std::{collections::HashMap, path::PathBuf, time::Duration};

use cry_common::apps::{AppConfig, LauncherConfig};
use cry_shell::{
    desktop::{self, Entry, IconCache},
    egui::{self, pos2, vec2, Align2, Color32, FontId, Key, Rect, Sense},
    icons::{self, Icon},
    style::{panel, theme},
    Anchor, App, Frame, KeyboardInteractivity, Layer, Spec,
};

enum Hit {
    App(usize),
    Calc(String),
    Run(String, bool),
    /// a result from a launcher plugin
    Plugin(plugins::Item),
    /// "type em to search emoji": picking it fills in the keyword
    PluginHint(usize),
    /// the plugin is still answering
    PluginWait(String),
}

struct Launcher {
    cfg: LauncherConfig,
    entries: Vec<Entry>,
    usage: HashMap<String, u32>,
    query: String,
    sel: usize,
    icons: IconCache,
    done: bool,
    opened: std::time::Instant,
    plugins: plugins::Plugins,
}

fn usage_path() -> PathBuf {
    cry_common::cache_dir().join("launcher-usage")
}

fn load_usage() -> HashMap<String, u32> {
    std::fs::read_to_string(usage_path())
        .unwrap_or_default()
        .lines()
        .filter_map(|l| {
            let (n, id) = l.split_once(' ')?;
            Some((id.to_string(), n.parse().ok()?))
        })
        .collect()
}

fn save_usage(u: &HashMap<String, u32>) {
    let _ = std::fs::create_dir_all(cry_common::cache_dir());
    let body: String = u.iter().map(|(id, n)| format!("{n} {id}\n")).collect();
    let _ = std::fs::write(usage_path(), body);
}

/// Subsequence fuzzy score; higher is better, None = no match.
fn fuzzy(hay: &str, needle: &str) -> Option<i32> {
    let h = hay.to_lowercase();
    let n = needle.to_lowercase();
    if n.is_empty() {
        return Some(0);
    }
    if h.starts_with(&n) {
        return Some(1000 - h.len() as i32);
    }
    if let Some(p) = h.find(&n) {
        let word_start = p == 0 || !h.as_bytes()[p - 1].is_ascii_alphanumeric();
        return Some(if word_start { 800 } else { 600 } - p as i32);
    }
    let mut score = 300;
    let mut hi = h.chars();
    let mut last = 0;
    for (k, c) in n.chars().enumerate() {
        let mut gap = 0;
        loop {
            match hi.next() {
                Some(x) if x == c => break,
                Some(_) => gap += 1,
                None => return None,
            }
        }
        if k > 0 {
            score -= gap * 3;
        }
        last += gap;
    }
    Some(score - last)
}

// ───────── calculator ─────────

struct P<'a> {
    s: &'a [u8],
    i: usize,
}

impl P<'_> {
    fn ws(&mut self) {
        while self.i < self.s.len() && self.s[self.i] == b' ' {
            self.i += 1;
        }
    }
    fn eat(&mut self, c: u8) -> bool {
        self.ws();
        if self.s.get(self.i) == Some(&c) {
            self.i += 1;
            true
        } else {
            false
        }
    }
    fn expr(&mut self) -> Option<f64> {
        let mut v = self.term()?;
        loop {
            if self.eat(b'+') {
                v += self.term()?;
            } else if self.eat(b'-') {
                v -= self.term()?;
            } else {
                return Some(v);
            }
        }
    }
    fn term(&mut self) -> Option<f64> {
        let mut v = self.power()?;
        loop {
            if self.eat(b'*') || self.eat(b'x') {
                v *= self.power()?;
            } else if self.eat(b'/') {
                v /= self.power()?;
            } else if self.eat(b'%') {
                v %= self.power()?;
            } else {
                return Some(v);
            }
        }
    }
    fn power(&mut self) -> Option<f64> {
        let b = self.unary()?;
        if self.eat(b'^') {
            return Some(b.powf(self.power()?));
        }
        Some(b)
    }
    fn unary(&mut self) -> Option<f64> {
        if self.eat(b'-') {
            return Some(-self.unary()?);
        }
        self.atom()
    }
    fn atom(&mut self) -> Option<f64> {
        self.ws();
        if self.eat(b'(') {
            let v = self.expr()?;
            self.eat(b')');
            return Some(v);
        }
        let st = self.i;
        while self.i < self.s.len() && (self.s[self.i].is_ascii_alphabetic()) {
            self.i += 1;
        }
        if self.i > st {
            let name = std::str::from_utf8(&self.s[st..self.i]).ok()?;
            return match name {
                "pi" => Some(std::f64::consts::PI),
                "e" => Some(std::f64::consts::E),
                f => {
                    let a = self.atom()?;
                    Some(match f {
                        "sqrt" => a.sqrt(),
                        "sin" => a.sin(),
                        "cos" => a.cos(),
                        "tan" => a.tan(),
                        "ln" => a.ln(),
                        "log" => a.log10(),
                        "abs" => a.abs(),
                        _ => return None,
                    })
                }
            };
        }
        while self.i < self.s.len() && (self.s[self.i].is_ascii_digit() || self.s[self.i] == b'.') {
            self.i += 1;
        }
        std::str::from_utf8(&self.s[st..self.i]).ok()?.parse().ok()
    }
}

fn calc(q: &str) -> Option<String> {
    let q = q.trim().trim_start_matches('=');
    if q.is_empty() || !q.chars().any(|c| c.is_ascii_digit()) {
        return None;
    }
    let mut p = P { s: q.as_bytes(), i: 0 };
    let v = p.expr()?;
    p.ws();
    if p.i != q.len() || !v.is_finite() {
        return None;
    }
    let s = if v.fract() == 0.0 && v.abs() < 1e15 { format!("{}", v as i64) } else { format!("{:.6}", v).trim_end_matches('0').trim_end_matches('.').to_string() };
    Some(s)
}

impl Launcher {
    fn hits(&self) -> Vec<Hit> {
        let q = self.query.trim_start();
        let mut out = vec![];
        // "em smile" goes to the plugin with keyword "em"
        if let Some((m, rest)) = self.plugins.route(q) {
            let g = self.plugins.state.lock().unwrap();
            if g.asked.as_ref().is_some_and(|(id, a)| *id == m.id && a == rest) {
                return g.items.iter().take(self.cfg.max_results.max(1)).cloned().map(Hit::Plugin).collect();
            }
            return vec![Hit::PluginWait(m.name.clone())];
        }
        let q = q.trim();
        if !q.is_empty() {
            for (i, m) in self.plugins.list.iter().enumerate() {
                if fuzzy(&m.name, q).is_some() || fuzzy(&m.description, q).is_some() {
                    out.push(Hit::PluginHint(i));
                }
            }
        }
        if self.cfg.run_commands {
            if let Some(cmd) = q.strip_prefix(">>") {
                return vec![Hit::Run(cmd.trim().into(), true)];
            }
            if let Some(cmd) = q.strip_prefix('>') {
                return vec![Hit::Run(cmd.trim().into(), false)];
            }
        }
        if self.cfg.calculator {
            let looks_math = q.starts_with('=') || q.chars().all(|c| c.is_ascii_digit() || " .+-*/%^()".contains(c));
            if looks_math {
                if let Some(r) = calc(q) {
                    out.push(Hit::Calc(r));
                }
            }
        }
        let mut scored: Vec<(i32, usize)> = self
            .entries
            .iter()
            .enumerate()
            .filter_map(|(i, e)| {
                let s = [fuzzy(&e.name, q).map(|s| s + 50), fuzzy(&e.generic, q), fuzzy(&e.keywords, q).map(|s| s - 100), fuzzy(&e.exec, q).map(|s| s - 150)]
                    .into_iter()
                    .flatten()
                    .max()?;
                let used = if self.cfg.remember_usage { *self.usage.get(&e.id).unwrap_or(&0) as i32 } else { 0 };
                Some((s + used.min(50) * 8, i))
            })
            .collect();
        scored.sort_by(|a, b| b.0.cmp(&a.0).then(self.entries[a.1].name.cmp(&self.entries[b.1].name)));
        out.extend(scored.into_iter().map(|(_, i)| Hit::App(i)));
        if out.is_empty() && !q.is_empty() && self.cfg.run_commands {
            out.push(Hit::Run(q.into(), false));
        }
        out.truncate(self.cfg.max_results.max(1));
        out
    }

    fn activate(&mut self, hit: &Hit) {
        match hit {
            Hit::PluginHint(i) => {
                if let Some(kw) = self.plugins.list.get(*i).and_then(|m| m.run.as_ref()).map(|r| r.keyword.clone()) {
                    self.query = format!("{kw} ");
                    self.sel = 0;
                }
                return;
            }
            Hit::PluginWait(_) => return,
            Hit::Plugin(it) => {
                let a = &it.action;
                if let Some(t) = a.strip_prefix("copy:") {
                    if cry_common::which("wl-copy") && !t.is_empty() {
                        let _ = std::process::Command::new("wl-copy").arg("--").arg(t).spawn();
                    }
                } else if let Some(u) = a.strip_prefix("open:") {
                    let _ = std::process::Command::new("xdg-open").arg(u).spawn();
                } else if let Some(c) = a.strip_prefix("run:") {
                    desktop::spawn(c);
                }
            }
            Hit::App(i) => {
                let e = self.entries[*i].clone();
                e.launch();
                *self.usage.entry(e.id.clone()).or_insert(0) += 1;
                save_usage(&self.usage);
            }
            Hit::Calc(r) => {
                if cry_common::which("wl-copy") {
                    desktop::spawn(&format!("wl-copy '{}'", r.replace('\'', "")));
                }
            }
            Hit::Run(cmd, term) => {
                if *term {
                    let t = cry_common::config::Config::load().map(|c| c.general.terminal).unwrap_or_else(|_| "foot".into());
                    desktop::spawn(&format!("{t} -e {cmd}"));
                } else {
                    desktop::spawn(cmd);
                }
            }
        }
        self.done = true;
    }
}

const ROW: f32 = 52.0;

impl App for Launcher {
    fn spec(&self, _: &str) -> Spec {
        Spec {
            namespace: "cry-launcher".into(),
            layer: Layer::Overlay,
            anchor: Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT,
            size: (0, 0),
            exclusive_zone: -1,
            keyboard: KeyboardInteractivity::Exclusive,
            ..Default::default()
        }
    }

    fn should_exit(&self) -> bool {
        self.done
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut Frame) {
        let t = theme();
        let full = Rect::from_min_size(pos2(0.0, 0.0), frame.size);
        let appear = (self.opened.elapsed().as_secs_f32() / 0.14).min(1.0);
        if self.cfg.dim_background {
            ui.painter().rect_filled(full, 0.0, Color32::from_black_alpha((110.0 * appear) as u8));
        }
        if let Some((m, rest)) = self.plugins.route(self.query.trim_start()) {
            let ctx = ui.ctx().clone();
            let (m, rest) = (m.clone(), rest.to_string());
            self.plugins.ask(&m, &rest, move || ctx.request_repaint());
        }
        let hits = self.hits();
        if self.sel >= hits.len() {
            self.sel = hits.len().saturating_sub(1);
        }
        // keys
        let (down, up, enter, esc) = ui.input_mut(|i| {
            (
                i.consume_key(egui::Modifiers::NONE, Key::ArrowDown) || i.consume_key(egui::Modifiers::NONE, Key::Tab) || i.consume_key(egui::Modifiers::CTRL, Key::N),
                i.consume_key(egui::Modifiers::NONE, Key::ArrowUp) || i.consume_key(egui::Modifiers::SHIFT, Key::Tab) || i.consume_key(egui::Modifiers::CTRL, Key::P),
                i.consume_key(egui::Modifiers::NONE, Key::Enter),
                i.consume_key(egui::Modifiers::NONE, Key::Escape),
            )
        });
        if esc {
            self.done = true;
            return;
        }
        if down && !hits.is_empty() {
            self.sel = (self.sel + 1) % hits.len();
        }
        if up && !hits.is_empty() {
            self.sel = (self.sel + hits.len() - 1) % hits.len();
        }
        if enter {
            if let Some(h) = hits.get(self.sel) {
                self.activate(h);
                return;
            }
        }

        let w = self.cfg.width as f32;
        let fs = self.cfg.font_size;
        let input_h = fs + 34.0;
        let list_h = hits.len() as f32 * ROW + if hits.is_empty() { 0.0 } else { 12.0 };
        let card = Rect::from_min_size(pos2(full.center().x - w / 2.0, full.height() * 0.22 - (1.0 - appear) * 12.0), vec2(w, input_h + list_h));
        panel(ui.painter(), card, 18.0, 0.96 * appear);

        // search field
        let sr = Rect::from_min_size(card.min, vec2(w, input_h));
        icons::draw(ui.painter(), Rect::from_center_size(pos2(sr.min.x + 28.0, sr.center().y), vec2(18.0, 18.0)), Icon::Search, t.dim);
        let edit_rect = Rect::from_min_max(pos2(sr.min.x + 50.0, sr.min.y + 8.0), pos2(sr.max.x - 16.0, sr.max.y - 8.0));
        let before = self.query.clone();
        let resp = ui.put(
            edit_rect,
            egui::TextEdit::singleline(&mut self.query)
                .frame(egui::Frame::NONE)
                .font(FontId::proportional(fs + 2.0))
                .hint_text("Search apps,  =2+2,  >command")
                .text_color(t.fg),
        );
        resp.request_focus();
        if self.query != before {
            self.sel = 0;
        }
        if !hits.is_empty() {
            ui.painter().line_segment([pos2(sr.min.x + 14.0, sr.max.y), pos2(sr.max.x - 14.0, sr.max.y)], egui::Stroke::new(1.0, Color32::from_white_alpha(16)));
        }

        // results
        let mut clicked = None;
        for (i, h) in hits.iter().enumerate() {
            let r = Rect::from_min_size(pos2(card.min.x + 8.0, sr.max.y + 6.0 + i as f32 * ROW), vec2(w - 16.0, ROW - 4.0));
            let resp = ui.interact(r, ui.scope_id().with(("hit", i)), Sense::click());
            if resp.hovered() && ui.input(|i| i.pointer.delta().length() > 0.0) {
                self.sel = i;
            }
            if i == self.sel {
                ui.painter().rect_filled(r, 12.0, t.accent.gamma_multiply(0.16));
                ui.painter().rect_filled(Rect::from_min_size(pos2(r.min.x, r.min.y + 12.0), vec2(3.0, r.height() - 24.0)), 2.0, t.accent);
            }
            let ir = Rect::from_center_size(pos2(r.min.x + 30.0, r.center().y), vec2(32.0, 32.0));
            let (title, sub) = match h {
                Hit::App(k) => {
                    let e = &self.entries[*k];
                    if self.cfg.show_icons {
                        match self.icons.get(ui.ctx(), &e.icon, 64) {
                            Some(tex) => {
                                ui.painter().image(tex.id(), ir, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
                            }
                            None => desktop::letter_tile(ui.painter(), ir, &e.name),
                        }
                    }
                    let sub = if !e.comment.is_empty() { e.comment.clone() } else { e.generic.clone() };
                    (e.name.clone(), sub)
                }
                Hit::Calc(r) => {
                    ui.painter().text(ir.center(), Align2::CENTER_CENTER, "=", FontId::proportional(24.0), t.accent);
                    (r.clone(), if cry_common::which("wl-copy") { "Enter copies the result".into() } else { "result".into() })
                }
                Hit::Run(cmd, term) => {
                    icons::draw(ui.painter(), ir.shrink(6.0), Icon::Grid, t.accent);
                    (cmd.clone(), if *term { "run in terminal".into() } else { "run command".into() })
                }
                Hit::Plugin(it) => {
                    let first: String = it.title.chars().take(2).collect();
                    ui.painter().text(ir.center(), Align2::CENTER_CENTER, first, FontId::proportional(20.0), t.accent);
                    (it.title.clone(), it.sub.clone())
                }
                Hit::PluginHint(i) => {
                    icons::draw(ui.painter(), ir.shrink(6.0), Icon::Grid, t.accent);
                    let m = &self.plugins.list[*i];
                    let kw = m.run.as_ref().map(|r| r.keyword.clone()).unwrap_or_default();
                    (m.name.clone(), format!("type \"{kw} \" then what you want  ·  {}", m.description))
                }
                Hit::PluginWait(name) => {
                    icons::draw(ui.painter(), ir.shrink(6.0), Icon::Grid, t.dim);
                    (format!("asking {name}…"), String::new())
                }
            };
            ui.painter().text(pos2(r.min.x + 60.0, r.center().y - 9.0), Align2::LEFT_CENTER, title, FontId::proportional(fs), t.fg);
            let sub: String = if sub.chars().count() > 70 { sub.chars().take(68).collect::<String>() + "…" } else { sub };
            ui.painter().text(pos2(r.min.x + 60.0, r.center().y + 11.0), Align2::LEFT_CENTER, sub, FontId::proportional(fs - 4.0), t.dim);
            if resp.clicked() {
                clicked = Some(i);
            }
        }
        if let Some(i) = clicked {
            self.activate(&hits[i]);
            return;
        }
        // click outside closes
        if ui.input(|i| i.pointer.any_click()) && ui.input(|i| i.pointer.interact_pos()).is_some_and(|p| !card.contains(p)) {
            self.done = true;
        }
        if appear < 1.0 {
            ui.ctx().request_repaint_after(Duration::from_millis(16));
        }
    }
}

/// mod+d again closes the open launcher.
fn toggle_existing() -> bool {
    let pid_file = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir).join("cry-launcher.pid");
    if let Ok(pid) = std::fs::read_to_string(&pid_file) {
        let pid = pid.trim();
        let alive = std::path::Path::new(&format!("/proc/{pid}/comm"))
            .exists()
            .then(|| std::fs::read_to_string(format!("/proc/{pid}/comm")).unwrap_or_default())
            .is_some_and(|c| c.trim() == "cry-launcher");
        if alive {
            let _ = std::process::Command::new("kill").arg(pid).status();
            let _ = std::fs::remove_file(&pid_file);
            return true;
        }
    }
    let _ = std::fs::write(&pid_file, std::process::id().to_string());
    false
}

fn main() {
    if std::env::args().any(|a| a == "--help" || a == "-h") {
        println!("cry-launcher — app launcher. Config: {}", LauncherConfig::path().display());
        return;
    }
    if toggle_existing() {
        return;
    }
    let res = cry_shell::run(|_| {
        let mut l = Launcher {
            cfg: LauncherConfig::load(),
            entries: desktop::entries(),
            usage: load_usage(),
            query: std::env::var("CRY_LAUNCHER_QUERY").unwrap_or_default(),
            sel: 0,
            icons: IconCache::default(),
            done: false,
            opened: std::time::Instant::now(),
            plugins: plugins::Plugins::load(),
        };
        // most-used first when the query is empty
        let u = l.usage.clone();
        l.entries.sort_by(|a, b| u.get(&b.id).unwrap_or(&0).cmp(u.get(&a.id).unwrap_or(&0)).then(a.name.to_lowercase().cmp(&b.name.to_lowercase())));
        l
    });
    let pid_file = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir).join("cry-launcher.pid");
    let _ = std::fs::remove_file(pid_file);
    if let Err(e) = res {
        eprintln!("cry-launcher: {e}");
        std::process::exit(1);
    }
}
