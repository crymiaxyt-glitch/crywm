//! weep's window: tabs, address bar, the page, menus. Drawn with egui in the crywm style.
#![allow(deprecated)] // Id::new: still the simplest stable id in egui 0.38

use crate::{
    block,
    draw::{self, ease_out, th, BAR, BG, FIELD},
    engine::{self, Ev, Shared},
    keys, settings,
    store::Store,
    wizard::{self, Wizard},
};
use cef::*;
use egui::{pos2, vec2, Align2, Color32, CornerRadius, FontId, Id, Key, Pos2, Rect, Sense, Stroke, StrokeKind};
use std::time::{Duration, Instant};

/// Text from the address bar → a URL (or a search with your engine).
pub fn to_url(input: &str) -> String {
    to_url_with(input, &settings::with(|s| s.search_template()))
}

pub fn to_url_with(input: &str, template: &str) -> String {
    let t = input.trim();
    if t.is_empty() {
        return String::new();
    }
    let lower = t.to_ascii_lowercase();
    if lower.contains("://") || ["about:", "view-source:", "data:", "file:", "chrome:", "weep:"].iter().any(|p| lower.starts_with(p)) {
        return t.to_string();
    }
    if t.starts_with('/') {
        return format!("file://{t}");
    }
    let looks_like_host = !t.contains(' ') && (t.contains('.') || lower.starts_with("localhost")) && !t.ends_with('.') && !t.starts_with('.');
    if looks_like_host {
        let scheme = if lower.starts_with("localhost") || lower.starts_with("127.") || lower.starts_with("192.168.") { "http" } else { "https" };
        return format!("{scheme}://{t}");
    }
    settings::search_url(template, t)
}

pub fn host_of(url: &str) -> String {
    let rest = url.split_once("://").map(|x| x.1).unwrap_or(url);
    let h = rest.split(['/', '?', '#']).next().unwrap_or("");
    h.trim_start_matches("www.").to_string()
}

/// `:settings` & co. (typed in the address bar)
pub const COMMANDS: &[(&str, &str)] = &[
    (":settings", "every option weep has"),
    (":history", "pages you visited"),
    (":bookmarks", "pages you starred"),
    (":downloads", "files you downloaded"),
    (":private", "open a private tab"),
    (":clear", "delete cookies, cache and history now"),
    (":wizard", "run the setup again"),
    (":restart", "close and reopen weep (keeps your tabs)"),
    (":about", "version, privacy and memory info"),
];

fn internal_title(name: &str) -> &'static str {
    match name {
        "settings" => "Settings",
        "history" => "History",
        "bookmarks" => "Bookmarks",
        "downloads" => "Downloads",
        "about" => "About weep",
        _ => "weep",
    }
}

// ───────────── tabs ─────────────

static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

pub struct Tab {
    pub id: u64,
    pub st: Shared,
    pub browser: Option<Browser>,
    /// what to load when the tab wakes up (sleeping / restored tabs), or weep:page
    pub url: String,
    pub title: String,
    pub last_active: Instant,
    pub pinned: bool,
    pub muted: bool,
    pub private: bool,
    /// last (url, title) written to history
    hist: (String, String),
}

fn fresh_state(url: &str, title: &str) -> Shared {
    let st: Shared = Default::default();
    {
        let mut s = st.borrow_mut();
        s.url = if url.starts_with("weep:") { String::new() } else { url.to_string() };
        s.title = title.to_string();
        s.scale = 1.0;
        s.size = (800, 600);
    }
    st
}

impl Tab {
    pub fn new(url: &str) -> Tab {
        Tab {
            id: NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            st: fresh_state(url, ""),
            browser: None,
            url: url.to_string(),
            title: String::new(),
            last_active: Instant::now(),
            pinned: false,
            muted: false,
            private: false,
            hist: Default::default(),
        }
    }
    pub fn host(&self) -> Option<BrowserHost> {
        self.browser.as_ref().and_then(|b| b.host())
    }
    pub fn internal(&self) -> Option<&str> {
        if self.browser.is_none() { self.url.strip_prefix("weep:") } else { None }
    }
    pub fn url(&self) -> String {
        if self.internal().is_some() {
            return self.url.clone();
        }
        let u = self.st.borrow().url.clone();
        if u.is_empty() { self.url.clone() } else { u }
    }
    /// What the address bar shows.
    pub fn shown_url(&self) -> String {
        match self.internal() {
            Some(n) => format!(":{n}"),
            None => self.url(),
        }
    }
    pub fn title(&self) -> String {
        if let Some(n) = self.internal() {
            return internal_title(n).into();
        }
        let st = self.st.borrow();
        if !st.title.is_empty() && st.title != st.url {
            st.title.clone()
        } else if !self.title.is_empty() {
            self.title.clone()
        } else {
            let u = self.url();
            if u.is_empty() { if self.private { "Private tab".into() } else { "New tab".into() } } else { host_of(&u) }
        }
    }
    pub fn is_blank(&self) -> bool {
        self.browser.is_none() && self.url.is_empty()
    }
    pub fn sleeping(&self) -> bool {
        self.browser.is_none() && !self.url.is_empty() && self.internal().is_none()
    }
    pub fn blocked(&self) -> u32 {
        self.browser.as_ref().map(|b| block::blocked_on(b.identifier())).unwrap_or(0)
    }
}

pub struct Download {
    pub id: u32,
    pub name: String,
    pub path: String,
    pub percent: i32,
    pub done: bool,
    pub failed: bool,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Pop {
    None,
    Menu,
    Downloads,
    Shield,
}

#[derive(Clone)]
enum Act {
    OpenTab(String),
    OpenPrivate(String),
    Copy(String),
    CopySelection,
    Cut,
    Paste,
    SelectAll,
    Back,
    Forward,
    Reload,
    Search(String),
    Download(String),
    Bookmark,
    // tab menu
    Pin(u64),
    Mute(u64),
    Duplicate(u64),
    ReloadTab(u64),
    CloseTab(u64),
    CloseOthers(u64),
    CloseRight(u64),
}

struct CtxMenu {
    pos: Pos2,
    items: Vec<(String, Option<Act>)>,
}

pub struct Weep {
    pub tabs: Vec<Tab>,
    pub cur: usize,
    closing: Vec<(Shared, Browser)>,
    addr: String,
    addr_typed: String,
    editing: bool,
    focus_addr: bool,
    page_focus: bool,
    pub page_rect: Rect,
    pointer_in_page: bool,
    drag_from_page: bool,
    last_click: (Instant, Pos2, i32),
    menu: Option<CtxMenu>,
    dialog: Option<engine::Dialog>,
    pub downloads: Vec<Download>,
    pop: Pop,
    closed: Vec<String>,
    copy_asked: Option<Instant>,
    /// file pickers open in puddle, waiting for an answer
    pickers: std::collections::HashMap<u64, FileDialogCallback>,
    pick_n: u64,
    pick_tx: std::sync::mpsc::Sender<(u64, Option<Vec<String>>)>,
    pick_rx: std::sync::mpsc::Receiver<(u64, Option<Vec<String>>)>,
    /// clipboard reads in flight (Ctrl+V)
    paste_tx: std::sync::mpsc::Sender<crate::paste::Got>,
    paste_rx: std::sync::mpsc::Receiver<crate::paste::Got>,
    /// the system clipboard can't be read: fall back to egui's text paste
    paste_text_only: bool,
    find: Option<String>,
    window_fullscreen: bool,
    last_session: String,
    last_save: Instant,
    pub ntp_query: String,
    title_sent: String,
    started: Instant,
    pub store: Store,
    wizard: Option<Wizard>,
    toasts: Vec<(String, Instant)>,
    sugg_sel: usize,
    /// what the suggestion popup shows (worked out before the address field each frame)
    sugg: Vec<(String, String, u8)>,
    sugg_rect: Rect,
    drag_tab: Option<u64>,
    pub restart: bool,
    pub section: usize,
    pub new_sc: (String, String),
    pub hist_query: String,
    pub mem_cache: Option<(Instant, f64, Vec<(String, f64)>)>,
    mem_at: Option<f32>,
    pub icon_texture: Option<egui::TextureHandle>,
    pub sleep_now: bool,
}

/// Set when weep should start again after closing (memory mode changed).
pub static RESTART: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn dims() -> (f32, f32) {
    if settings::with(|s| s.compact) { (34.0, 40.0) } else { (40.0, 46.0) }
}

impl Weep {
    pub fn new(cc: &eframe::CreationContext, urls: Vec<String>, private: bool) -> Weep {
        let ctx = cc.egui_ctx.clone();
        let _ = engine::CTX.set(ctx.clone());
        ctx.set_fonts(cry_shell::style::fonts());
        cry_shell::style::theme().apply(&ctx);
        ctx.all_styles_mut(|s| {
            s.visuals.panel_fill = BG;
            s.interaction.selectable_labels = false;
            s.spacing.scroll = egui::style::ScrollStyle::thin();
        });
        let cfg = settings::get();
        block::set_enabled(cfg.block_ads);
        let (pick_tx, pick_rx) = std::sync::mpsc::channel();
        let (paste_tx, paste_rx) = std::sync::mpsc::channel();
        let mut w = Weep {
            tabs: vec![],
            cur: 0,
            closing: vec![],
            addr: String::new(),
            addr_typed: String::new(),
            editing: false,
            focus_addr: false,
            page_focus: false,
            page_rect: Rect::NOTHING,
            pointer_in_page: false,
            drag_from_page: false,
            last_click: (Instant::now(), Pos2::ZERO, 0),
            menu: None,
            dialog: None,
            downloads: vec![],
            pop: Pop::None,
            closed: vec![],
            copy_asked: None,
            pickers: Default::default(),
            pick_n: 0,
            pick_tx,
            pick_rx,
            paste_tx,
            paste_rx,
            paste_text_only: false,
            find: None,
            window_fullscreen: false,
            last_session: String::new(),
            last_save: Instant::now(),
            ntp_query: String::new(),
            title_sent: String::new(),
            started: Instant::now(),
            store: Store::load(),
            wizard: (!cfg.wizard_done || std::env::var_os("WEEP_WIZARD").is_some()).then(Wizard::new),
            toasts: vec![],
            sugg_sel: 0,
            sugg: vec![],
            sugg_rect: Rect::NOTHING,
            drag_tab: None,
            restart: false,
            section: 0,
            new_sc: Default::default(),
            hist_query: String::new(),
            mem_cache: None,
            mem_at: std::env::var("WEEP_MEM_AT").ok().and_then(|s| s.parse().ok()),
            icon_texture: None,
            sleep_now: false,
        };
        // restore the last session (tabs sleep until opened), then any URLs given
        if cfg.restore_session {
            if let Some((tabs, cur)) = load_session() {
                for (u, pinned) in tabs {
                    let mut t = Tab::new(&u);
                    t.pinned = pinned;
                    w.tabs.push(t);
                }
                w.cur = cur.min(w.tabs.len().saturating_sub(1));
            }
        }
        for u in urls {
            let mut t = Tab::new(&command_url(&u).unwrap_or_else(|| to_url(&u)));
            t.private = private && t.internal().is_none();
            w.tabs.push(t);
            w.cur = w.tabs.len() - 1;
        }
        if private && w.tabs.iter().all(|t| !t.private) {
            let mut t = Tab::new("");
            t.private = true;
            w.tabs.push(t);
            w.cur = w.tabs.len() - 1;
        }
        if w.tabs.is_empty() {
            w.tabs.push(Tab::new(""));
        }
        // test hook: load every tab right away (RAM measurements)
        if std::env::var_os("WEEP_WAKE_ALL").is_some() {
            let cur = w.cur;
            for (i, t) in w.tabs.iter_mut().enumerate() {
                if !t.url.is_empty() && t.internal().is_none() {
                    t.browser = engine::create_in(&t.st, &t.url.clone(), false);
                    // background tabs are hidden, like after a real tab switch
                    if i != cur {
                        if let Some(h) = t.host() {
                            h.was_hidden(1);
                        }
                    }
                }
            }
        }
        w
    }

    fn tab(&mut self) -> &mut Tab {
        &mut self.tabs[self.cur]
    }

    fn index_of(&self, id: u64) -> Option<usize> {
        self.tabs.iter().position(|t| t.id == id)
    }

    pub fn toast(&mut self, s: impl Into<String>) {
        self.toasts.push((s.into(), Instant::now()));
        if self.toasts.len() > 3 {
            self.toasts.remove(0);
        }
    }

    pub fn new_tab(&mut self, url: &str, foreground: bool) {
        self.new_tab_ext(url, foreground, self.tabs.get(self.cur).is_some_and(|t| t.private) && !url.starts_with("weep:"));
    }

    fn new_tab_ext(&mut self, url: &str, foreground: bool, private: bool) {
        // new tabs go after the current one (and after the pinned ones)
        let pinned = self.tabs.iter().filter(|t| t.pinned).count();
        let at = (self.cur + 1).max(pinned).min(self.tabs.len());
        let mut t = Tab::new(url);
        t.private = private;
        self.tabs.insert(at, t);
        if foreground {
            let was = self.cur;
            if at <= was && was < self.tabs.len() {
                self.cur += 1;
            }
            self.switch(at);
            if url.is_empty() {
                self.ntp_query.clear();
            }
        } else if at <= self.cur {
            self.cur += 1;
        }
    }

    pub fn switch(&mut self, i: usize) {
        if i >= self.tabs.len() || i == self.cur {
            return;
        }
        if let Some(h) = self.tabs.get(self.cur).and_then(|t| t.host()) {
            h.was_hidden(1);
        }
        self.cur = i;
        let t = self.tab();
        t.last_active = Instant::now();
        if let Some(h) = t.host() {
            h.was_hidden(0);
            h.set_focus(1);
        }
        self.pop = Pop::None;
        self.menu = None;
        self.editing = false;
        self.addr = self.tabs[self.cur].shown_url();
    }

    pub fn close_tab(&mut self, i: usize) {
        if i >= self.tabs.len() {
            return;
        }
        let t = self.tabs.remove(i);
        let u = t.url();
        if !u.is_empty() && !t.private {
            self.closed.push(u);
        }
        if let Some(b) = t.browser {
            block::reset(b.identifier());
            if let Some(h) = b.host() {
                h.close_browser(1);
            }
            self.closing.push((t.st, b));
        }
        if self.tabs.is_empty() {
            self.tabs.push(Tab::new(""));
        }
        if self.cur >= self.tabs.len() || (i < self.cur) {
            self.cur = self.cur.saturating_sub(1).min(self.tabs.len() - 1);
        }
        let t = &mut self.tabs[self.cur];
        if let Some(h) = t.host() {
            h.was_hidden(0);
        }
        self.addr = t.shown_url();
    }

    /// Show a weep:page — in this tab if it has nothing loaded, else in a new one.
    pub fn open_internal(&mut self, name: &str) {
        let url = format!("weep:{name}");
        if let Some(i) = self.tabs.iter().position(|t| t.url == url && t.browser.is_none()) {
            self.switch(i);
            return;
        }
        let t = &self.tabs[self.cur];
        if t.is_blank() || t.internal().is_some() {
            let t = self.tab();
            t.url = url;
            t.private = false;
            self.addr = self.tabs[self.cur].shown_url();
            self.editing = false;
        } else {
            self.new_tab_ext(&url, true, false);
        }
        draw::replay(&engine::CTX.get().cloned().unwrap_or_default(), ("page-in", name));
    }

    fn command(&mut self, cmd: &str) -> bool {
        match cmd {
            "settings" | "prefs" | "preferences" | "config" => self.open_internal("settings"),
            "history" => self.open_internal("history"),
            "bookmarks" => self.open_internal("bookmarks"),
            "downloads" => self.open_internal("downloads"),
            "about" | "version" => self.open_internal("about"),
            "wizard" | "setup" | "welcome" | "tutorial" => self.wizard = Some(Wizard::new()),
            "private" | "incognito" => self.new_tab_ext("", true, true),
            "new" | "newtab" => self.new_tab("", true),
            "clear" => self.clear_data(),
            "restart" => {
                self.restart = true;
                if let Some(c) = engine::CTX.get() {
                    c.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
            "keys" | "help" => {
                self.wizard = Some(Wizard::new());
                if let Some(w) = &mut self.wizard {
                    w.jump_to_tour();
                }
            }
            _ => return false,
        }
        true
    }

    pub fn clear_data(&mut self) {
        if let Some(cm) = cookie_manager_get_global_manager(None) {
            cm.delete_cookies(None, None, None);
        }
        if let Some(ctx) = request_context_get_global_context() {
            ctx.clear_http_auth_credentials(None);
        }
        self.store.clear_history();
        self.closed.clear();
        crate::icons::clear_cache();
        // Chromium's cache and site storage can't be dropped while it runs: next start does it
        let _ = std::fs::write(crate::data_dir().join("clear-cache"), b"");
        self.toast("Cookies & history deleted — cache and site storage clear on next start");
    }

    pub(crate) fn navigate(&mut self, input: &str) {
        let t = input.trim();
        if let Some(c) = t.strip_prefix(':').or_else(|| t.strip_prefix("weep:")) {
            let c = c.trim().to_ascii_lowercase();
            if self.command(&c) {
                self.editing = false;
                return;
            }
            if !c.contains(' ') && !c.contains('.') {
                self.toast(format!("no command :{c} — try :settings"));
                return;
            }
        }
        let url = to_url(input);
        if url.is_empty() {
            return;
        }
        let tab = &mut self.tabs[self.cur];
        if tab.internal().is_some() {
            tab.url.clear();
        }
        tab.url = url.clone();
        tab.st.borrow_mut().url = url.clone();
        match &tab.browser {
            Some(b) => {
                if let Some(f) = b.main_frame() {
                    f.load_url(Some(&url.as_str().into()));
                }
            }
            None => tab.browser = engine::create_in(&tab.st, &url, tab.private),
        }
        self.editing = false;
        self.page_focus = true;
        self.addr = url;
        if let Some(h) = self.tab().host() {
            h.set_focus(1);
        }
    }

    fn toggle_bookmark(&mut self) {
        let t = &self.tabs[self.cur];
        if t.internal().is_some() || t.is_blank() {
            return;
        }
        let (u, title) = (t.url(), t.title());
        let on = self.store.toggle_bookmark(&u, &title);
        self.store.save();
        self.toast(if on { "Bookmarked ★" } else { "Bookmark removed" });
    }

    fn act(&mut self, a: Act) {
        let t = &self.tabs[self.cur];
        let frame = t.browser.as_ref().and_then(|b| b.focused_frame().or_else(|| b.main_frame()));
        match a {
            Act::OpenTab(u) => self.new_tab(&u, false),
            Act::OpenPrivate(u) => self.new_tab_ext(&u, true, true),
            Act::Copy(s) => {
                if let Some(c) = engine::CTX.get() {
                    c.copy_text(s);
                }
            }
            Act::CopySelection => self.copy_selection(false),
            Act::Cut => self.copy_selection(true),
            Act::Paste => self.start_paste(),
            Act::SelectAll => {
                if let Some(f) = frame {
                    f.select_all();
                }
            }
            Act::Back => {
                if let Some(b) = &t.browser {
                    b.go_back();
                }
            }
            Act::Forward => {
                if let Some(b) = &t.browser {
                    b.go_forward();
                }
            }
            Act::Reload => {
                if let Some(b) = &t.browser {
                    b.reload();
                }
            }
            Act::Search(q) => {
                let u = settings::search_url(&settings::with(|s| s.search_template()), &q);
                self.new_tab(&u, true);
            }
            Act::Download(u) => {
                if let Some(h) = t.host() {
                    h.start_download(Some(&u.as_str().into()));
                }
            }
            Act::Bookmark => self.toggle_bookmark(),
            Act::Pin(id) => {
                if let Some(i) = self.index_of(id) {
                    let cur_id = self.tabs[self.cur].id;
                    let mut t = self.tabs.remove(i);
                    t.pinned = !t.pinned;
                    let pinned = self.tabs.iter().filter(|t| t.pinned).count();
                    self.tabs.insert(pinned, t);
                    self.cur = self.index_of(cur_id).unwrap_or(0);
                }
            }
            Act::Mute(id) => {
                if let Some(i) = self.index_of(id) {
                    let t = &mut self.tabs[i];
                    t.muted = !t.muted;
                    if let Some(h) = t.host() {
                        h.set_audio_muted(t.muted as i32);
                    }
                }
            }
            Act::Duplicate(id) => {
                if let Some(i) = self.index_of(id) {
                    let (u, p) = (self.tabs[i].url(), self.tabs[i].private);
                    self.switch(i);
                    self.new_tab_ext(&u, true, p);
                }
            }
            Act::ReloadTab(id) => {
                if let Some(b) = self.index_of(id).and_then(|i| self.tabs[i].browser.clone()) {
                    b.reload();
                }
            }
            Act::CloseTab(id) => {
                if let Some(i) = self.index_of(id) {
                    self.close_tab(i);
                }
            }
            Act::CloseOthers(id) => {
                let ids: Vec<u64> = self.tabs.iter().filter(|t| t.id != id && !t.pinned).map(|t| t.id).collect();
                for x in ids {
                    if let Some(i) = self.index_of(x) {
                        self.close_tab(i);
                    }
                }
                if let Some(i) = self.index_of(id) {
                    self.switch(i);
                }
            }
            Act::CloseRight(id) => {
                if let Some(i) = self.index_of(id) {
                    let ids: Vec<u64> = self.tabs[i + 1..].iter().filter(|t| !t.pinned).map(|t| t.id).collect();
                    for x in ids {
                        if let Some(j) = self.index_of(x) {
                            self.close_tab(j);
                        }
                    }
                }
            }
        }
    }

    /// Copy the page's selection onto the (Wayland) clipboard via a tiny script.
    fn copy_selection(&mut self, cut: bool) {
        let t = &self.tabs[self.cur];
        let Some(f) = t.browser.as_ref().and_then(|b| b.focused_frame().or_else(|| b.main_frame())) else { return };
        let js = "(function(){var s=String(window.getSelection());var a=document.activeElement;\
                  if(!s&&a&&(a.tagName=='INPUT'||a.tagName=='TEXTAREA')&&a.selectionStart!=null)s=a.value.substring(a.selectionStart,a.selectionEnd);\
                  console.log('\\u0001weep-copy\\u0001'+s);})()";
        f.execute_java_script(Some(&js.into()), Some(&"weep://copy".into()), 0);
        self.copy_asked = Some(Instant::now());
        if cut {
            f.del();
        }
    }

    /// Ctrl+V: read the clipboard off the UI thread (files, pictures, text)
    fn start_paste(&mut self) {
        if self.paste_text_only {
            if let Some(c) = engine::CTX.get() {
                c.send_viewport_cmd(egui::ViewportCommand::RequestPaste);
            }
            return;
        }
        let tx = self.paste_tx.clone();
        let ctx = engine::CTX.get().cloned();
        std::thread::spawn(move || {
            let _ = tx.send(crate::paste::read());
            if let Some(c) = ctx {
                c.request_repaint();
            }
        });
    }

    fn finish_pastes(&mut self) {
        while let Ok(got) = self.paste_rx.try_recv() {
            use crate::paste::Got;
            let t = &self.tabs[self.cur];
            match got {
                Got::Text(text) => {
                    if let Some(f) = t.browser.as_ref().and_then(|b| b.focused_frame().or_else(|| b.main_frame())) {
                        f.execute_java_script(Some(&crate::paste::js_text(&text).as_str().into()), Some(&"weep://paste".into()), 0);
                    }
                }
                Got::Files(files) => {
                    let n = files.len();
                    if let Some(f) = t.browser.as_ref().and_then(|b| b.focused_frame().or_else(|| b.main_frame())) {
                        f.execute_java_script(Some(&crate::paste::js(&files).as_str().into()), Some(&"weep://paste".into()), 0);
                    }
                    self.toast(if n == 1 { format!("pasted {}", files[0].0) } else { format!("pasted {n} files") });
                }
                Got::TooBig => self.toast("that's too big to paste (64 MB max)"),
                Got::Nothing => {}
                Got::Unsupported => {
                    self.paste_text_only = true;
                    self.start_paste();
                }
            }
        }
        while let Ok((id, r)) = self.pick_rx.try_recv() {
            let Some(cb) = self.pickers.remove(&id) else { continue };
            match r {
                Some(paths) => {
                    let mut l = CefStringList::new();
                    for p in &paths {
                        l.append(p);
                    }
                    cb.cont(Some(&mut l));
                }
                None => cb.cancel(),
            }
        }
    }

    // ───────────── engine events ─────────────

    fn drain(&mut self, ctx: &egui::Context) {
        self.finish_pastes();
        let evs: Vec<Ev> = engine::EVENTS.with(|q| q.borrow_mut().drain(..).collect());
        for e in evs {
            match e {
                Ev::Open { url, foreground } => {
                    if url.is_empty() {
                        self.new_tab("", true);
                    } else if let Some(c) = url.strip_prefix(':') {
                        // `weep :private`, `weep :settings`… from a shell
                        if !self.command(c) {
                            self.toast(format!("no command :{c}"));
                        }
                    } else {
                        self.new_tab(&url, foreground);
                    }
                }
                Ev::Copy(text) => {
                    // only answers to our own copy request: pages can't fill the clipboard
                    if self.copy_asked.take().is_some_and(|t| t.elapsed() < Duration::from_secs(2)) && !text.is_empty() {
                        if let Some(c) = engine::CTX.get() {
                            c.copy_text(text);
                        }
                    }
                }
                Ev::Dialog(d) => {
                    if let Some(old) = self.dialog.replace(d) {
                        old.cb.cont(0, None);
                    }
                }
                Ev::Files(a) => {
                    self.pick_n += 1;
                    let id = self.pick_n;
                    self.pickers.insert(id, a.cb);
                    let ask = crate::paste::Ask { multiple: a.multiple, folder: a.folder, save: a.save, title: a.title, default: a.default, accept: a.accept };
                    crate::paste::pick(id, ask, self.pick_tx.clone(), ctx.clone());
                }
                Ev::Menu(m) => self.open_menu(m),
                Ev::Download { id, name, path, percent, done, failed } => match self.downloads.iter_mut().find(|d| d.id == id) {
                    Some(d) => {
                        if !name.is_empty() {
                            d.name = name;
                            d.path = path;
                        }
                        let finished = done && !d.done;
                        d.percent = percent;
                        d.done = done;
                        d.failed = failed;
                        if finished {
                            let n = d.name.clone();
                            self.toast(format!("Downloaded {}", draw::trunc(&n, 40)));
                        }
                    }
                    None => {
                        self.downloads.insert(0, Download { id, name, path, percent, done, failed });
                        self.open_pop(ctx, Pop::Downloads);
                    }
                },
                Ev::Icon { page, img } => crate::icons::put(ctx, &page, img),
            }
        }
        // tabs whose browser went away on its own (window.close())
        let mut gone = vec![];
        for (i, t) in self.tabs.iter().enumerate() {
            if t.browser.is_some() && t.st.borrow().closed {
                gone.push(i);
            }
        }
        for i in gone.into_iter().rev() {
            self.tabs[i].browser = None;
            self.close_tab(i);
        }
        self.closing.retain(|(st, _)| !st.borrow().closed);
    }

    fn open_pop(&mut self, ctx: &egui::Context, p: Pop) {
        self.pop = if self.pop == p { Pop::None } else { p };
        draw::replay(ctx, "pop-open");
    }

    fn open_menu(&mut self, m: engine::Menu) {
        // Chromium's own items aren't used: our clipboard and tabs work differently
        m.cb.cancel();
        let mut items: Vec<(String, Option<Act>)> = vec![];
        if !m.link.is_empty() {
            items.push(("Open link in new tab".into(), Some(Act::OpenTab(m.link.clone()))));
            items.push(("Open link in private tab".into(), Some(Act::OpenPrivate(m.link.clone()))));
            items.push(("Copy link".into(), Some(Act::Copy(m.link.clone()))));
            items.push(("Save link as…".into(), Some(Act::Download(m.link.clone()))));
            items.push((String::new(), None));
        }
        if !m.image.is_empty() {
            items.push(("Open image in new tab".into(), Some(Act::OpenTab(m.image.clone()))));
            items.push(("Copy image address".into(), Some(Act::Copy(m.image.clone()))));
            items.push(("Save image".into(), Some(Act::Download(m.image.clone()))));
            items.push((String::new(), None));
        }
        if m.editable {
            items.push(("Cut".into(), Some(Act::Cut)));
            items.push(("Copy".into(), Some(Act::CopySelection)));
            items.push(("Paste".into(), Some(Act::Paste)));
            items.push(("Select all".into(), Some(Act::SelectAll)));
            items.push((String::new(), None));
        } else if !m.selection.is_empty() {
            let short: String = m.selection.chars().take(24).collect();
            items.push(("Copy".into(), Some(Act::CopySelection)));
            let eng = settings::with(|s| s.engine_name());
            items.push((format!("Search {eng} for “{short}{}”", if m.selection.chars().count() > 24 { "…" } else { "" }), Some(Act::Search(m.selection.clone()))));
            items.push((String::new(), None));
        }
        let st = m.tab.borrow();
        if st.can_back {
            items.push(("Back".into(), Some(Act::Back)));
        }
        if st.can_fwd {
            items.push(("Forward".into(), Some(Act::Forward)));
        }
        items.push(("Reload".into(), Some(Act::Reload)));
        if !st.url.is_empty() && !st.url.starts_with("view-source:") {
            let marked = self.store.is_bookmarked(&st.url);
            items.push((if marked { "Remove bookmark" } else { "Bookmark this page" }.into(), Some(Act::Bookmark)));
            items.push(("View page source".into(), Some(Act::OpenTab(format!("view-source:{}", st.url)))));
        }
        drop(st);
        while items.last().is_some_and(|i| i.1.is_none()) {
            items.pop();
        }
        self.menu = Some(CtxMenu { pos: self.page_rect.min + m.pos.to_vec2(), items });
        if let Some(c) = engine::CTX.get() {
            draw::replay(c, "menu-open");
        }
        let _ = m.items;
    }

    fn tab_menu(&mut self, ctx: &egui::Context, id: u64, pos: Pos2) {
        let Some(i) = self.index_of(id) else { return };
        let t = &self.tabs[i];
        let mut items: Vec<(String, Option<Act>)> = vec![
            ("New tab".into(), None),
            (if t.pinned { "Unpin tab" } else { "Pin tab" }.into(), Some(Act::Pin(id))),
            (if t.muted { "Unmute tab" } else { "Mute tab" }.into(), Some(Act::Mute(id))),
            ("Duplicate".into(), Some(Act::Duplicate(id))),
        ];
        items.remove(0);
        if t.browser.is_some() {
            items.push(("Reload".into(), Some(Act::ReloadTab(id))));
        }
        items.push((String::new(), None));
        items.push(("Close tab".into(), Some(Act::CloseTab(id))));
        if self.tabs.len() > 1 {
            items.push(("Close other tabs".into(), Some(Act::CloseOthers(id))));
        }
        if i + 1 < self.tabs.len() {
            items.push(("Close tabs to the right".into(), Some(Act::CloseRight(id))));
        }
        self.menu = Some(CtxMenu { pos, items });
        draw::replay(ctx, "menu-open");
    }

    // ───────────── housekeeping ─────────────

    fn housekeeping(&mut self, ctx: &egui::Context) {
        let cfg = settings::get();
        // the current tab is always awake
        let cur = self.cur;
        {
            let t = &mut self.tabs[cur];
            if t.browser.is_none() && !t.url.is_empty() && t.internal().is_none() {
                t.st.borrow_mut().closed = false;
                t.browser = engine::create_in(&t.st, &t.url.clone(), t.private);
                if t.muted {
                    if let Some(h) = t.host() {
                        h.set_audio_muted(1);
                    }
                }
            }
            t.last_active = Instant::now();
        }
        // background tabs untouched for a while go to sleep (their RAM is freed)
        let forced = std::mem::take(&mut self.sleep_now);
        let secs = std::env::var("WEEP_SLEEP_SECS").ok().and_then(|s| s.parse().ok()).unwrap_or(cfg.sleep_minutes as u64 * 60);
        if secs > 0 || forced {
            let sleep_after = if forced { Duration::ZERO } else { Duration::from_secs(secs) };
            for (i, t) in self.tabs.iter_mut().enumerate() {
                // private tabs would lose their logins: they stay awake
                if i == cur || t.browser.is_none() || t.private || t.last_active.elapsed() < sleep_after {
                    continue;
                }
                let st = t.st.borrow();
                if st.loading {
                    continue;
                }
                let (u, title) = (st.url.clone(), st.title.clone());
                drop(st);
                t.url = u;
                t.title = title;
                let b = t.browser.take().unwrap();
                block::reset(b.identifier());
                if let Some(h) = b.host() {
                    h.close_browser(1);
                }
                let fresh = fresh_state(&t.url, &t.title);
                self.closing.push((std::mem::replace(&mut t.st, fresh), b));
            }
        }
        // history + favicons
        for t in self.tabs.iter_mut() {
            // private tabs leave no trace: no history, no saved icons
            if t.private {
                continue;
            }
            let Some(b) = t.browser.clone() else { continue };
            let mut st = t.st.borrow_mut();
            if st.favicons_new && !st.loading {
                st.favicons_new = false;
                if let Some(icon) = st.favicons.first().cloned() {
                    let page = st.url.clone();
                    drop(st);
                    engine::fetch_favicon(&b, &page, &icon);
                    st = t.st.borrow_mut();
                }
            }
            if cfg.history && !st.loading && !st.url.is_empty() && (st.url.clone(), st.title.clone()) != t.hist {
                t.hist = (st.url.clone(), st.title.clone());
                let (u, ti) = t.hist.clone();
                drop(st);
                self.store.visit(&u, &ti);
            }
        }
        // the private context goes away with the last private tab
        if !self.tabs.iter().any(|t| t.private && t.browser.is_some()) && self.closing.is_empty() {
            crate::privacy::drop_private_context();
        }
        // keep the session file current
        if self.last_save.elapsed() > Duration::from_secs(2) {
            self.last_save = Instant::now();
            let s = session_json(&self.tabs, self.cur);
            if s != self.last_session {
                let _ = std::fs::write(crate::data_dir().join("session.json"), &s);
                self.last_session = s;
            }
            self.store.save();
        }
        self.toasts.retain(|(_, t)| t.elapsed() < Duration::from_millis(3200));
        if !self.toasts.is_empty() {
            ctx.request_repaint_after(Duration::from_millis(33));
        }
        // WEEP_MEM_AT=secs: print RAM use of the real windowed browser once
        if let Some(at) = self.mem_at {
            if self.started.elapsed().as_secs_f32() >= at {
                self.mem_at = None;
                for t in &self.tabs {
                    let st = t.st.borrow();
                    println!("  {:<10} {}  — {}", if t.browser.is_none() { "asleep" } else if st.loading { "loading" } else { "loaded" }, t.url(), st.title);
                }
                crate::mem::measure();
            }
        }
    }

    pub fn shutdown(&mut self) {
        if self.restart {
            RESTART.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        let cfg = settings::get();
        let s = if cfg.clear_on_exit { "{}".to_string() } else { session_json(&self.tabs, self.cur) };
        let _ = std::fs::write(crate::data_dir().join("session.json"), s);
        if cfg.clear_on_exit {
            if let Some(cm) = cookie_manager_get_global_manager(None) {
                cm.delete_cookies(None, None, None);
            }
            self.store.clear_history();
            crate::icons::clear_cache();
            // the whole Chromium profile goes before the next start
            let _ = std::fs::write(crate::data_dir().join("clear-all"), b"");
        }
        self.store.save();
        for t in self.tabs.drain(..) {
            if let Some(b) = t.browser {
                if let Some(h) = b.host() {
                    h.close_browser(1);
                }
                self.closing.push((t.st, b));
            }
        }
        // let Chromium finish closing them (and flush the cookie deletion)
        let until = Instant::now() + Duration::from_secs(2);
        while Instant::now() < until && self.closing.iter().any(|(st, _)| !st.borrow().closed) {
            do_message_loop_work();
            std::thread::sleep(Duration::from_millis(10));
        }
        self.closing.clear();
    }

    // ───────────── keyboard shortcuts ─────────────

    fn shortcuts(&mut self, ctx: &egui::Context) {
        use egui::Modifiers as M;
        let c = M::CTRL;
        let cs = M::CTRL | M::SHIFT;
        let k = |m: M, key: Key| ctx.input_mut(|i| i.consume_key(m, key));
        if k(cs, Key::N) {
            self.new_tab_ext("", true, true);
        }
        if k(cs, Key::T) {
            if let Some(u) = self.closed.pop() {
                self.new_tab(&u, true);
            }
        }
        if k(c, Key::T) {
            self.new_tab("", true);
        }
        if k(c, Key::W) || k(c, Key::F4) {
            self.close_tab(self.cur);
        }
        if k(c, Key::L) || k(M::ALT, Key::D) || k(M::NONE, Key::F6) {
            self.focus_addr = true;
        }
        if k(c, Key::D) {
            self.toggle_bookmark();
        }
        if k(c, Key::H) {
            self.open_internal("history");
        }
        if k(c, Key::J) {
            self.open_internal("downloads");
        }
        if k(c, Key::Comma) {
            self.open_internal("settings");
        }
        if k(cs, Key::Delete) {
            self.clear_data();
        }
        let n = self.tabs.len();
        if k(cs, Key::Tab) || k(c, Key::PageUp) {
            self.switch((self.cur + n - 1) % n);
        } else if k(c, Key::Tab) || k(c, Key::PageDown) {
            self.switch((self.cur + 1) % n);
        }
        for (i, key) in [Key::Num1, Key::Num2, Key::Num3, Key::Num4, Key::Num5, Key::Num6, Key::Num7, Key::Num8].into_iter().enumerate() {
            if k(c, key) {
                self.switch(i.min(n - 1));
            }
        }
        if k(c, Key::Num9) {
            self.switch(n - 1);
        }
        let b = self.tabs[self.cur].browser.clone();
        if k(cs, Key::R) {
            if let Some(b) = &b {
                b.reload_ignore_cache();
            }
        } else if k(c, Key::R) || k(M::NONE, Key::F5) {
            if let Some(b) = &b {
                b.reload();
            }
        }
        if k(M::ALT, Key::ArrowLeft) {
            if let Some(b) = &b {
                b.go_back();
            }
        }
        if k(M::ALT, Key::ArrowRight) {
            if let Some(b) = &b {
                b.go_forward();
            }
        }
        let zoom = |d: f64| {
            if let Some(h) = b.as_ref().and_then(|b| b.host()) {
                let z = if d == 0.0 { 0.0 } else { (h.zoom_level() + d).clamp(-7.0, 9.0) };
                h.set_zoom_level(z);
            }
        };
        if k(c, Key::Plus) || k(c, Key::Equals) || k(cs, Key::Equals) {
            zoom(0.5);
        }
        if k(c, Key::Minus) {
            zoom(-0.5);
        }
        if k(c, Key::Num0) {
            zoom(0.0);
        }
        if k(c, Key::F) && b.is_some() {
            self.find = Some(String::new());
            draw::replay(ctx, "find-open");
        }
        if k(M::NONE, Key::F11) {
            self.window_fullscreen = !self.window_fullscreen;
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(self.window_fullscreen));
        }
        if k(M::NONE, Key::Escape) {
            if self.menu.is_some() || self.pop != Pop::None || self.find.is_some() {
                self.menu = None;
                self.pop = Pop::None;
                self.find = None;
                if let Some(h) = b.as_ref().and_then(|b| b.host()) {
                    h.stop_finding(1);
                }
            } else if self.tabs[self.cur].st.borrow().fullscreen {
                if let Some(h) = b.as_ref().and_then(|b| b.host()) {
                    h.exit_fullscreen(1);
                }
            } else if self.editing {
                self.editing = false;
                self.addr = self.tabs[self.cur].shown_url();
                self.sugg.clear();
                ctx.memory_mut(|m| m.surrender_focus(Id::new("address")));
            } else if let Some(b) = &b {
                if b.is_loading() == 1 {
                    b.stop_load();
                } else {
                    // Escape belongs to the page
                    send_key(b, 27, keys::mods(&ctx.input(|i| i.modifiers)), true);
                    send_key(b, 27, 0, false);
                }
            }
        }
    }
}

/// `:settings` given on the command line / from a second launch.
fn command_url(s: &str) -> Option<String> {
    let c = s.trim().strip_prefix(':')?;
    matches!(c, "settings" | "history" | "bookmarks" | "downloads" | "about").then(|| format!("weep:{c}"))
}

fn send_key(b: &Browser, vk: i32, mods: u32, down: bool) {
    if let Some(h) = b.host() {
        let ev = KeyEvent { type_: if down { KeyEventType::RAWKEYDOWN } else { KeyEventType::KEYUP }, modifiers: mods, windows_key_code: vk, ..Default::default() };
        h.send_key_event(Some(&ev));
    }
}

fn send_char(b: &Browser, c: u16, mods: u32) {
    if let Some(h) = b.host() {
        let ev = KeyEvent { type_: KeyEventType::CHAR, modifiers: mods, windows_key_code: c as i32, character: c, unmodified_character: c, ..Default::default() };
        h.send_key_event(Some(&ev));
    }
}

fn popup_frame() -> egui::Frame {
    egui::Frame::NONE
        .fill(Color32::from_rgb(22, 22, 28))
        .corner_radius(14)
        .stroke(Stroke::new(1.0, Color32::from_white_alpha(18)))
        .inner_margin(8)
        .shadow(egui::Shadow { offset: [0, 10], blur: 32, spread: 0, color: Color32::from_black_alpha(150) })
}

/// Fade + small drop for a popover that just opened.
fn pop_in(ui: &mut egui::Ui, key: &str) {
    let k = ease_out(draw::age(ui.ctx(), key) / 0.16);
    ui.set_opacity(k);
}

fn menu_item(ui: &mut egui::Ui, label: &str, hint: &str, w: f32) -> bool {
    let t = th();
    let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width().max(w), 30.0), Sense::click());
    let h = draw::anim(ui.ctx(), (r.min.y as i32, label, "mi"), resp.hovered(), 0.1);
    if h > 0.0 {
        ui.painter().rect_filled(r, 8.0, t.accent.gamma_multiply(0.22 * h));
    }
    ui.painter().text(r.left_center() + vec2(10.0, 0.0), Align2::LEFT_CENTER, label, FontId::proportional(13.5), t.fg);
    if !hint.is_empty() {
        ui.painter().text(r.right_center() - vec2(10.0, 0.0), Align2::RIGHT_CENTER, hint, FontId::proportional(12.0), t.dim);
    }
    resp.clicked()
}

fn separator(ui: &mut egui::Ui) {
    ui.add_space(3.0);
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter().rect_filled(r, 0.0, Color32::from_white_alpha(14));
    ui.add_space(3.0);
}

// ───────────── the frame ─────────────

impl eframe::App for Weep {
    /// test hooks: WEEP_TEST_CLICK="x,y" clicks there 4 s in,
    /// WEEP_TEST_PASTE=1 pastes 5 s in
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
        static STEP: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);
        let el = START.get_or_init(Instant::now).elapsed().as_secs_f32();
        if let Ok(spec) = std::env::var("WEEP_TEST_CLICK") {
            let st = STEP.load(std::sync::atomic::Ordering::Relaxed);
            if el > 4.0 && st < 3 {
                STEP.store(st + 1, std::sync::atomic::Ordering::Relaxed);
                let mut it = spec.split(',').filter_map(|v| v.parse::<f32>().ok());
                let pos = pos2(it.next().unwrap_or(0.0), it.next().unwrap_or(0.0));
                raw.events.push(egui::Event::PointerMoved(pos));
                if st >= 1 {
                    raw.events.push(egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed: st == 1, modifiers: Default::default() });
                }
            }
            ctx.request_repaint();
        }
        if std::env::var_os("WEEP_TEST_PASTE").is_some() {
            static DONE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
            if el > 5.0 && !DONE.swap(true, std::sync::atomic::Ordering::Relaxed) {
                self.start_paste();
            }
            ctx.request_repaint();
        }
    }

    fn clear_color(&self, _v: &egui::Visuals) -> [f32; 4] {
        [BG.r() as f32 / 255.0, BG.g() as f32 / 255.0, BG.b() as f32 / 255.0, 1.0]
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let _ = frame;
        let ctx = ui.ctx().clone();
        do_message_loop_work();
        crate::icons::poll(&ctx);
        self.drain(&ctx);
        self.housekeeping(&ctx);
        let full = ctx.content_rect();

        if let Some(w) = &mut self.wizard {
            match w.show(ui, full) {
                wizard::Out::Stay => {}
                wizard::Out::Done { restart } => {
                    self.wizard = None;
                    if restart {
                        self.restart = true;
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                }
            }
            ctx.request_repaint_after(Duration::from_millis(250));
            return;
        }

        self.shortcuts(&ctx);
        let (strip_h, bar_h) = dims();
        let page_fs = self.tabs[self.cur].st.borrow().fullscreen;
        let chrome = !page_fs;
        let page_rect = if chrome { Rect::from_min_max(pos2(full.min.x + 6.0, full.min.y + strip_h + bar_h), pos2(full.max.x - 6.0, full.max.y - 6.0)) } else { full };
        if chrome {
            self.tab_strip(ui, full);
            self.toolbar(ui, full);
        }
        let internal = self.tabs[self.cur].internal().map(String::from);
        if let Some(name) = internal {
            self.page_rect = page_rect;
            self.internal_page(ui, page_rect, &name);
        } else if self.tabs[self.cur].is_blank() {
            self.page_rect = page_rect;
            self.new_tab_page(ui, page_rect);
        } else {
            self.page(ui, page_rect);
        }
        if chrome {
            self.suggestions(ui);
        }
        self.overlays(ui, full);
        self.draw_toasts(ui, full);

        // window title follows the page
        let title = format!("{} — weep", self.tabs[self.cur].title());
        if title != self.title_sent {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.clone()));
            self.title_sent = title;
        }
        if page_fs != self.window_fullscreen && (page_fs || !self.window_fullscreen) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(page_fs));
            self.window_fullscreen = page_fs;
        }
        if self.tabs.iter().any(|t| t.st.borrow().loading) {
            ctx.request_repaint_after(Duration::from_millis(33));
        }
        // keep the Chromium pump ticking even when nothing else happens
        ctx.request_repaint_after(Duration::from_millis(250));
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.shutdown();
    }
}

impl Weep {
    fn tab_strip(&mut self, ui: &mut egui::Ui, full: Rect) {
        let t = th();
        let ctx = ui.ctx().clone();
        let (strip_h, _) = dims();
        let p = ui.painter().clone();
        let strip = Rect::from_min_size(full.min, vec2(full.width(), strip_h));
        let n = self.tabs.len();
        let pinned = self.tabs.iter().filter(|t| t.pinned).count();
        let pin_w = strip_h + 2.0;
        let plus_w = 34.0;
        let avail = strip.width() - 16.0 - plus_w - 8.0 - pinned as f32 * pin_w;
        let w = (avail / (n - pinned).max(1) as f32).clamp(44.0, 230.0);
        let now = self.started.elapsed().as_secs_f32();
        let pad = 6.0;

        // where each tab belongs
        let mut slots = vec![];
        let mut x = strip.min.x + 8.0;
        for tab in &self.tabs {
            let tw = if tab.pinned { pin_w } else { w };
            slots.push((x, tw));
            x += tw;
        }
        let end_x = x;
        let pointer = ctx.input(|i| i.pointer.hover_pos());

        // active tab's background glides to it
        let (ax, aw) = slots[self.cur];
        let gx = draw::glide(&ctx, "tab-active-x", ax, 0.18);
        let gw = draw::glide(&ctx, "tab-active-w", aw, 0.18);
        let private_cur = self.tabs[self.cur].private;
        let active_r = Rect::from_min_size(pos2(gx, strip.min.y + pad), vec2(gw - 4.0, strip_h - pad));
        p.rect_filled(active_r.expand2(vec2(0.0, 2.0)).translate(vec2(0.0, 2.0)), CornerRadius { nw: 11, ne: 11, sw: 0, se: 0 }, if private_cur { Color32::from_rgb(30, 22, 40) } else { BAR });
        p.line_segment([pos2(active_r.min.x + 12.0, active_r.min.y + 0.5), pos2(active_r.max.x - 12.0, active_r.min.y + 0.5)], Stroke::new(1.5, if private_cur { Color32::from_rgb(190, 140, 255) } else { t.accent.gamma_multiply(0.8) }));

        let mut switch_to = None;
        let mut close = None;
        let mut menu_for = None;
        let mut drag_target: Option<(u64, usize)> = None;
        for i in 0..n {
            let tab = &self.tabs[i];
            let id = tab.id;
            let dragging = self.drag_tab == Some(id);
            let (sx, tw) = slots[i];
            let born = ease_out(draw::age(&ctx, ("tab-born", id)) / 0.22);
            let mut xx = draw::glide(&ctx, ("tab-x", id), sx, 0.18);
            if dragging {
                if let Some(pp) = pointer {
                    xx = (pp.x - tw / 2.0).clamp(strip.min.x + 4.0, end_x - tw);
                }
            }
            let r = Rect::from_min_size(pos2(xx, strip.min.y + pad), vec2((tw - 4.0) * born, strip_h - pad));
            let resp = ui.interact(r, Id::new(("tab", id)), Sense::click_and_drag());
            let active = i == self.cur;
            let hover = draw::anim(&ctx, ("tabh", id), resp.hovered() && !active, 0.12);
            if hover > 0.0 {
                p.rect_filled(r.shrink2(vec2(0.0, 3.0)), 9.0, Color32::from_white_alpha((10.0 * hover) as u8));
            }
            if dragging {
                p.rect_filled(r, 10.0, Color32::from_white_alpha(14));
            }
            let mut pp = p.with_clip_rect(r.expand(1.0));
            pp.set_opacity(born);
            let st = tab.st.borrow();
            let ic = pos2(r.min.x + if tab.pinned { r.width() / 2.0 } else { 18.0 }, r.center().y);
            let icon_r = Rect::from_center_size(ic, vec2(16.0, 16.0));
            if st.loading {
                draw::spinner(&pp, ic, 6.5, t.accent, now);
            } else if tab.private && tab.is_blank() {
                draw::mask(&pp, ic, 16.0, Color32::from_rgb(190, 140, 255));
            } else if let Some(name) = tab.internal() {
                match name {
                    "settings" | "about" => draw::gear(&pp, ic, 7.0, t.accent),
                    "bookmarks" => draw::star(&pp, ic, 7.5, t.accent, true),
                    "downloads" => draw::download_icon(&pp, icon_r.shrink(2.0), t.accent),
                    _ => draw::reload_icon(&pp, icon_r.shrink(2.0), t.accent, 0.0),
                }
            } else if tab.sleeping() {
                pp.circle_stroke(ic, 7.0, Stroke::new(1.2, t.dim));
                pp.text(ic, Align2::CENTER_CENTER, "z", FontId::proportional(9.5), t.dim);
            } else if tab.is_blank() {
                pp.circle_filled(ic, 7.5, t.accent.gamma_multiply(0.85));
                draw::plus(&pp, ic, 3.5, Color32::BLACK, 1.5);
            } else {
                let u = if st.url.is_empty() { tab.url.clone() } else { st.url.clone() };
                let mut sub = ui.new_child(egui::UiBuilder::new().max_rect(r));
                sub.set_opacity(born);
                draw::site_icon(&sub, icon_r, &u, &tab.title(), false, false);
            }
            drop(st);
            if tab.private && !tab.is_blank() {
                pp.circle_filled(ic + vec2(6.0, 6.0), 4.5, Color32::from_rgb(150, 100, 230));
            }
            if !tab.pinned {
                let show_x = active || resp.hovered();
                let mut right = r.max.x - if show_x { 26.0 } else { 8.0 };
                if tab.muted {
                    draw::speaker(&pp, pos2(right - 6.0, r.center().y), t.dim, true);
                    right -= 18.0;
                }
                let text_w = right - (r.min.x + 31.0);
                if text_w > 16.0 {
                    let font = FontId::proportional(13.0);
                    let title = draw::fit(&pp, &tab.title(), &font, text_w);
                    pp.text(pos2(r.min.x + 31.0, r.center().y), Align2::LEFT_CENTER, title, font, if active { t.fg } else { t.dim });
                }
                if show_x && r.width() > 60.0 {
                    let xr = Rect::from_center_size(pos2(r.max.x - 14.0, r.center().y), vec2(18.0, 18.0));
                    let xresp = ui.interact(xr, Id::new(("tabx", id)), Sense::click());
                    if xresp.hovered() {
                        pp.circle_filled(xr.center(), 9.0, Color32::from_white_alpha(22));
                    }
                    draw::cross(&pp, xr.shrink(5.5), if xresp.hovered() { t.fg } else { t.dim }, 1.4);
                    if xresp.clicked() {
                        close = Some(i);
                    }
                }
            } else if tab.muted {
                draw::speaker(&pp, ic + vec2(8.0, -8.0), t.dim, true);
            }
            if resp.drag_started() {
                self.drag_tab = Some(id);
            }
            if dragging {
                if let Some(pp) = pointer {
                    // the slot under the pointer, within the tab's group (pinned / not)
                    let target = slots.iter().position(|(sx, sw)| pp.x < sx + sw).unwrap_or(n - 1);
                    let target = if tab.pinned { target.min(pinned.saturating_sub(1)) } else { target.max(pinned) };
                    drag_target = Some((id, target));
                }
            }
            if resp.clicked() {
                switch_to = Some(i);
            }
            if resp.middle_clicked() {
                close = Some(i);
            }
            if resp.secondary_clicked() {
                menu_for = Some((id, resp.interact_pointer_pos().unwrap_or(r.left_bottom())));
            }
            if resp.hovered() && !dragging {
                resp.on_hover_text(self.tabs[i].title());
            }
        }
        if let Some((id, target)) = drag_target {
            if let Some(from) = self.index_of(id) {
                if from != target {
                    let cur_id = self.tabs[self.cur].id;
                    let t = self.tabs.remove(from);
                    self.tabs.insert(target, t);
                    self.cur = self.index_of(cur_id).unwrap_or(0);
                }
            }
        }
        if ctx.input(|i| !i.pointer.any_down()) {
            self.drag_tab = None;
        }
        let px = draw::glide(&ctx, "plus-x", end_x + 2.0, 0.18);
        let pr = Rect::from_min_size(pos2(px, strip.min.y + pad + (strip_h - pad - (plus_w - 6.0)) / 2.0), vec2(plus_w - 6.0, plus_w - 6.0));
        let resp = draw::icon_button(ui, pr, true, |p, r, c| draw::plus(p, r.center(), 5.5, c, 1.8));
        if resp.on_hover_text("New tab (Ctrl+T) · right-click: private").clicked() {
            self.new_tab("", true);
        }
        if ui.interact(pr, ui.id().with(("ib", pr.min.x as i32, pr.min.y as i32)), Sense::click()).secondary_clicked() {
            self.new_tab_ext("", true, true);
        }
        if let Some(i) = close {
            self.close_tab(i);
        } else if let Some(i) = switch_to {
            self.switch(i);
        }
        if let Some((id, pos)) = menu_for {
            self.tab_menu(&ctx, id, pos);
        }
    }

    fn toolbar(&mut self, ui: &mut egui::Ui, full: Rect) {
        let t = th();
        let ctx = ui.ctx().clone();
        let (strip_h, bar_h) = dims();
        let bar = Rect::from_min_size(pos2(full.min.x, full.min.y + strip_h), vec2(full.width(), bar_h));
        let p = ui.painter().clone();
        let private = self.tabs[self.cur].private;
        p.rect_filled(bar, 0.0, if private { Color32::from_rgb(30, 22, 40) } else { BAR });
        let (can_back, can_fwd, loading, progress, url) = {
            let tab = &self.tabs[self.cur];
            let st = tab.st.borrow();
            (st.can_back, st.can_fwd, st.loading, st.progress, if tab.internal().is_some() || st.url.is_empty() { tab.url.clone() } else { st.url.clone() })
        };
        let y = bar.center().y;
        let bs = bar_h - 12.0;
        let btn = |x: f32| Rect::from_center_size(pos2(x, y), vec2(bs, bs));
        let b = self.tabs[self.cur].browser.clone();
        if draw::icon_button(ui, btn(bar.min.x + 24.0), can_back, |p, r, c| draw::arrow(p, r, c, true)).on_hover_text("Back (Alt+←)").clicked() {
            if let Some(b) = &b {
                b.go_back();
            }
        }
        if draw::icon_button(ui, btn(bar.min.x + 24.0 + bs + 2.0), can_fwd, |p, r, c| draw::arrow(p, r, c, false)).on_hover_text("Forward (Alt+→)").clicked() {
            if let Some(b) = &b {
                b.go_forward();
            }
        }
        let spin = draw::glide(&ctx, ("reload-spin", self.tabs[self.cur].id), if loading { 0.0 } else { std::f32::consts::TAU }, 0.5);
        if draw::icon_button(ui, btn(bar.min.x + 24.0 + 2.0 * (bs + 2.0)), b.is_some(), |p, r, c| if loading { draw::cross(p, r.shrink(1.5), c, 1.8) } else { draw::reload_icon(p, r, c, spin) })
            .on_hover_text(if loading { "Stop (Esc)" } else { "Reload (Ctrl+R)" })
            .clicked()
        {
            if let Some(b) = &b {
                if loading {
                    b.stop_load();
                } else {
                    b.reload();
                }
            }
        }

        // right side: menu, downloads, shield
        let mut rx = bar.max.x - 24.0;
        if draw::icon_button(ui, btn(rx), true, |p, r, c| draw::dots_icon(p, r, c)).on_hover_text("Menu").clicked() {
            self.open_pop(&ctx, Pop::Menu);
        }
        rx -= bs + 2.0;
        if !self.downloads.is_empty() {
            let active = self.downloads.iter().any(|d| !d.done && !d.failed);
            let pct = self.downloads.iter().find(|d| !d.done && !d.failed).map(|d| d.percent.max(0) as f32 / 100.0);
            let r = btn(rx);
            if draw::icon_button(ui, r, true, |p, r, c| draw::download_icon(p, r, if active { t.accent } else { c })).on_hover_text("Downloads").clicked() {
                self.open_pop(&ctx, Pop::Downloads);
            }
            if let Some(f) = pct {
                let pts: Vec<Pos2> = (0..=32).map(|i| r.center() + vec2(0.0, 0.0) + egui::Vec2::angled(-std::f32::consts::FRAC_PI_2 + i as f32 / 32.0 * f * std::f32::consts::TAU) * (bs / 2.0 - 1.0)).collect();
                p.add(egui::Shape::line(pts, Stroke::new(2.0, t.accent)));
                ctx.request_repaint_after(Duration::from_millis(100));
            }
            rx -= bs + 2.0;
        }
        let blocked = self.tabs[self.cur].blocked();
        let site = block::site_of(&host_of(&url)).to_string();
        let off = !block::enabled() || (!site.is_empty() && block::allowed_sites().read().unwrap().contains(&site));
        let sr = btn(rx);
        let resp = draw::icon_button(ui, sr, true, |p, r, c| draw::shield_icon(p, r, if off { c.gamma_multiply(0.5) } else { t.accent }, !off && blocked > 0));
        if blocked > 0 && !off {
            // the badge pops when the count goes up
            let bump = draw::glide(&ctx, ("badge", self.tabs[self.cur].id), blocked as f32, 0.3);
            let pop = 1.0 + ((blocked as f32 - bump).clamp(0.0, 1.0)) * 0.35;
            let badge = pos2(sr.max.x - 6.0, sr.min.y + 7.0);
            let txt = if blocked > 99 { "99+".to_string() } else { blocked.to_string() };
            let bw = 8.0 + txt.len() as f32 * 5.5;
            p.rect_filled(Rect::from_center_size(badge, vec2(bw, 14.0) * pop), 7.0, t.accent);
            p.text(badge, Align2::CENTER_CENTER, txt, FontId::proportional(9.5 * pop), Color32::BLACK);
        }
        if resp.on_hover_text("Tracker & ad blocking").clicked() {
            self.open_pop(&ctx, Pop::Shield);
        }

        // the address pill
        let ph = bar_h - 14.0;
        let ar = Rect::from_min_max(pos2(bar.min.x + 24.0 + 3.0 * (bs + 2.0) - 4.0, y - ph / 2.0), pos2(rx - bs / 2.0 - 8.0, y + ph / 2.0));
        let rad = ph / 2.0;
        let focus_k = draw::anim(&ctx, "addr-focus", self.editing, 0.18);
        let hover_k = draw::anim(&ctx, "addr-hover", ui.rect_contains_pointer(ar) && !self.editing, 0.12);
        p.rect_filled(ar, rad, draw::lerp_color(FIELD, Color32::from_rgb(18, 18, 24), hover_k * 0.7));
        if focus_k > 0.0 {
            p.rect_stroke(ar, rad, Stroke::new(1.5, t.accent.gamma_multiply(0.9 * focus_k)), StrokeKind::Outside);
            p.rect_stroke(ar.expand(3.0 * focus_k), rad + 3.0, Stroke::new(3.0, t.accent.gamma_multiply(0.15 * focus_k)), StrokeKind::Outside);
        } else {
            p.rect_stroke(ar, rad, Stroke::new(1.0, Color32::from_white_alpha(12)), StrokeKind::Inside);
        }
        let ir = Rect::from_center_size(pos2(ar.min.x + 18.0, y), vec2(11.0, 12.0));
        let internal = self.tabs[self.cur].internal().is_some();
        if self.editing || url.is_empty() {
            draw::glass(&p, ir.center(), t.dim);
        } else if internal {
            draw::gear(&p, ir.center(), 6.0, t.accent);
        } else if url.starts_with("https://") {
            draw::lock_icon(&p, ir, t.dim);
        } else if url.starts_with("http://") {
            draw::lock_icon(&p, ir, Color32::from_rgb(240, 150, 90));
        } else {
            p.circle_stroke(ir.center(), 5.5, Stroke::new(1.5, t.dim));
        }
        // bookmark star
        let mut text_right = ar.max.x - 14.0;
        let web = !url.is_empty() && !internal;
        if web && !self.editing {
            let marked = self.store.is_bookmarked(&url);
            let sr = Rect::from_center_size(pos2(ar.max.x - 18.0, y), vec2(26.0, 26.0));
            let sresp = ui.interact(sr, Id::new("star"), Sense::click());
            let k = draw::anim(&ctx, ("star-on", url.as_str()), marked, 0.25);
            let h = draw::anim(&ctx, "star-h", sresp.hovered(), 0.12);
            let col = draw::lerp_color(if h > 0.5 { t.fg } else { t.dim }, Color32::from_rgb(255, 205, 80), k);
            draw::star(&p, sr.center(), 7.0 + k * 0.8 * (1.0 - k) * 4.0, col, marked);
            if sresp.on_hover_text(if marked { "Remove bookmark (Ctrl+D)" } else { "Bookmark (Ctrl+D)" }).clicked() {
                self.toggle_bookmark();
            }
            text_right -= 24.0;
        }
        let text_r = Rect::from_min_max(pos2(ar.min.x + 34.0, ar.min.y), pos2(text_right, ar.max.y));
        if !self.editing && !self.focus_addr {
            self.addr = self.tabs[self.cur].shown_url();
        }
        let id = Id::new("address");
        // arrow keys pick a suggestion (before the text field sees them)
        if self.editing {
            let (up, down) = ctx.input_mut(|i| (i.consume_key(egui::Modifiers::NONE, Key::ArrowUp), i.consume_key(egui::Modifiers::NONE, Key::ArrowDown)));
            let n = self.sugg.len();
            if down && n > 0 {
                self.sugg_sel = (self.sugg_sel + 1).min(n - 1);
            }
            if up {
                self.sugg_sel = self.sugg_sel.saturating_sub(1);
            }
        }
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(text_r).layout(egui::Layout::left_to_right(egui::Align::Center)));
        let eng = settings::with(|s| s.engine_name());
        let te = egui::TextEdit::singleline(&mut self.addr)
            .id(id)
            .frame(egui::Frame::NONE)
            .font(FontId::proportional(14.0))
            .hint_text(egui::RichText::new(format!("Search {eng}, type a URL or :command")).color(t.dim.gamma_multiply(0.8)))
            .desired_width(text_r.width())
            .text_color(if self.editing { t.fg } else { Color32::TRANSPARENT });
        let out = te.show(&mut child);
        let r = out.response;
        if self.focus_addr {
            self.focus_addr = false;
            r.request_focus();
            let mut state = out.state;
            state.cursor.set_char_range(Some(egui::text::CCursorRange::two(egui::text::CCursor::new(0), egui::text::CCursor::new(self.addr.chars().count()))));
            state.store(ui.ctx(), id);
        }
        if r.gained_focus() {
            self.page_focus = false;
            self.addr_typed.clear();
            self.sugg_sel = 0;
            if let Some(h) = self.tabs[self.cur].host() {
                h.set_focus(0);
            }
        }
        if r.changed() {
            self.addr_typed = self.addr.clone();
            self.sugg_sel = 0;
            self.sugg = self.suggestion_list();
            draw::replay(&ctx, "sugg-open");
        }
        let was_editing = self.editing;
        self.editing = r.has_focus();
        // pretty form when not editing: host bright, the rest dim
        if !was_editing && !self.addr.is_empty() {
            let shown = self.addr.trim_start_matches("https://").trim_start_matches("www.");
            let (hpart, rest) = match shown.find('/') {
                Some(i) => (&shown[..i], &shown[i..]),
                None => (shown, ""),
            };
            let font = FontId::proportional(14.0);
            let g = p.layout_no_wrap(hpart.to_string(), font.clone(), t.fg);
            let pos = pos2(text_r.min.x + 2.0, y - g.size().y / 2.0);
            let hw = g.size().x;
            p.galley(pos, g, if internal { t.accent } else { t.fg });
            let room = text_r.width() - hw - 8.0;
            if room > 20.0 && rest.len() > 1 {
                p.text(pos2(pos.x + hw, y), Align2::LEFT_CENTER, draw::fit(&p, rest, &font, room), font, t.dim.gamma_multiply(0.9));
            }
        }
        if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
            let target = if self.sugg_sel > 0 { self.sugg.get(self.sugg_sel).map(|s| s.0.clone()) } else { None };
            let a = target.unwrap_or_else(|| self.addr.clone());
            self.addr_typed.clear();
            self.sugg.clear();
            self.navigate(&a);
        }

        // progress: eases forward, fades out when done
        let tid = self.tabs[self.cur].id;
        let shown = draw::anim(&ctx, ("prog-vis", tid), loading, 0.35);
        if shown > 0.0 {
            let target = if loading { progress.max(0.08) as f32 } else { 1.0 };
            let prog = draw::glide(&ctx, ("prog", tid), target, 0.4);
            let w = prog * bar.width();
            let pr = Rect::from_min_size(pos2(bar.min.x, bar.max.y - 2.0), vec2(w, 2.0));
            p.rect_filled(pr, 1.0, t.accent.gamma_multiply(shown));
            p.rect_filled(Rect::from_min_size(pos2(pr.max.x - 60.0, pr.min.y), vec2(60.0f32.min(w), 2.0)), 1.0, t.accent2.gamma_multiply(shown));
        }
    }

    /// (url-or-input, title, kind) — kind: 0 search, 1 bookmark, 2 history, 3 command
    fn suggestion_list(&self) -> Vec<(String, String, u8)> {
        let q = self.addr_typed.trim();
        if q.is_empty() {
            return vec![];
        }
        let mut v = vec![];
        if q.starts_with(':') {
            for (c, d) in COMMANDS {
                if c.starts_with(&q.to_ascii_lowercase()) {
                    v.push((c.to_string(), d.to_string(), 3));
                }
            }
            v.insert(0, (q.to_string(), String::new(), 3));
            return v;
        }
        v.push((q.to_string(), String::new(), 0));
        if settings::with(|s| s.suggestions) {
            for (u, title, bm) in self.store.suggest(q, 6) {
                v.push((u, title, if bm { 1 } else { 2 }));
            }
        }
        v
    }

    fn suggestions(&mut self, ui: &mut egui::Ui) {
        // focus left the address bar: keep the list only while a click on it is landing
        if !self.editing && !ui.ctx().input(|i| i.pointer.hover_pos()).is_some_and(|p| self.sugg_rect.contains(p)) {
            self.sugg.clear();
        }
        let list = self.sugg.clone();
        if list.len() <= 1 {
            self.sugg_rect = Rect::NOTHING;
            return;
        }
        let t = th();
        let ctx = ui.ctx().clone();
        let (strip_h, bar_h) = dims();
        let x0 = ui.ctx().content_rect().min.x + 24.0 + 3.0 * (bar_h - 12.0 + 2.0) - 4.0;
        let w = 620.0f32.min(ui.ctx().content_rect().width() - x0 - 120.0);
        let mut go = None;
        let area = egui::Area::new(Id::new("suggest")).fixed_pos(pos2(x0, strip_h + bar_h - 4.0)).order(egui::Order::Foreground).show(&ctx, |ui| {
            pop_in(ui, "sugg-open");
            popup_frame().show(ui, |ui| {
                ui.set_width(w);
                ui.spacing_mut().item_spacing.y = 1.0;
                let eng = settings::with(|s| s.engine_name());
                for (i, (u, title, kind)) in list.iter().enumerate() {
                    let (r, resp) = ui.allocate_exact_size(vec2(w, 36.0), Sense::click());
                    let sel = i == self.sugg_sel;
                    let h = draw::anim(&ctx, ("sg", i), sel || resp.hovered(), 0.08);
                    if h > 0.0 {
                        ui.painter().rect_filled(r, 9.0, t.accent.gamma_multiply(0.2 * h));
                    }
                    let ic = Rect::from_center_size(pos2(r.min.x + 20.0, r.center().y), vec2(18.0, 18.0));
                    let p = ui.painter();
                    let font = FontId::proportional(13.5);
                    match kind {
                        0 => {
                            let is_url = to_url(u) != settings::search_url(&settings::with(|s| s.search_template()), u);
                            draw::glass(p, ic.center(), t.dim);
                            let label = if is_url { format!("Go to {u}") } else { format!("{u}  — search {eng}") };
                            p.text(pos2(r.min.x + 40.0, r.center().y), Align2::LEFT_CENTER, draw::fit(p, &label, &font, w - 60.0), font, t.fg);
                        }
                        3 => {
                            draw::gear(p, ic.center(), 6.5, t.accent);
                            p.text(pos2(r.min.x + 40.0, r.center().y), Align2::LEFT_CENTER, u, font, t.accent);
                            p.text(pos2(r.min.x + 150.0, r.center().y), Align2::LEFT_CENTER, title, FontId::proportional(12.5), t.dim);
                        }
                        _ => {
                            draw::site_icon(ui, ic, u, title, false, false);
                            let p = ui.painter();
                            let tt = if title.is_empty() { host_of(u) } else { title.clone() };
                            let tg = draw::fit(p, &tt, &font, w * 0.55);
                            let tw = p.layout_no_wrap(tg.clone(), font.clone(), t.fg).size().x;
                            p.text(pos2(r.min.x + 40.0, r.center().y), Align2::LEFT_CENTER, tg, font, t.fg);
                            let shown_u = u.trim_start_matches("https://").trim_start_matches("www.");
                            let room = w - 40.0 - tw - 50.0;
                            if room > 40.0 {
                                p.text(pos2(r.min.x + 52.0 + tw, r.center().y), Align2::LEFT_CENTER, draw::fit(p, shown_u, &FontId::proportional(12.0), room), FontId::proportional(12.0), t.dim);
                            }
                            if *kind == 1 {
                                draw::star(p, pos2(r.max.x - 18.0, r.center().y), 6.0, Color32::from_rgb(255, 205, 80), true);
                            }
                        }
                    }
                    if resp.clicked() {
                        go = Some(u.clone());
                    }
                }
            });
        });
        self.sugg_rect = area.response.rect;
        if let Some(u) = go {
            self.sugg.clear();
            self.addr_typed.clear();
            ctx.memory_mut(|m| m.surrender_focus(Id::new("address")));
            self.navigate(&u);
        }
    }

    fn page(&mut self, ui: &mut egui::Ui, rect: Rect) {
        let ctx = ui.ctx().clone();
        let t = th();
        let ppp = ctx.pixels_per_point();
        self.page_rect = rect;
        let tab = &self.tabs[self.cur];
        // size / scale → Chromium
        {
            let mut st = tab.st.borrow_mut();
            let want = (rect.width().round() as i32, rect.height().round() as i32);
            let scale_changed = (st.scale - ppp).abs() > 0.001;
            if st.size != want || scale_changed {
                st.size = want;
                st.scale = ppp;
                drop(st);
                if let Some(h) = tab.host() {
                    if scale_changed {
                        h.notify_screen_info_changed();
                    }
                    h.was_resized();
                }
            }
        }
        let round = if tab.st.borrow().fullscreen { 0 } else { 12 };
        let p = ui.painter().clone();
        let mut retry = false;
        {
            let st = tab.st.borrow();
            let shown = draw::anim(&ctx, ("painted", tab.id), st.tex.is_some(), 0.25);
            p.rect_filled(rect, round, draw::PAGE);
            if let Some(tex) = &st.tex {
                egui::Image::from_texture(egui::load::SizedTexture::new(tex.id(), rect.size())).corner_radius(round).tint(Color32::WHITE.gamma_multiply(shown)).paint_at(ui, rect);
            } else {
                // waiting for the first paint
                draw::spinner(&p, rect.center(), 14.0, t.accent.gamma_multiply(0.7), self.started.elapsed().as_secs_f32());
                ctx.request_repaint_after(Duration::from_millis(33));
            }
            if let (Some(pr), Some(pt)) = (st.popup_rect, &st.popup_tex) {
                let r = Rect::from_min_size(rect.min + pr.min.to_vec2() / ppp, pr.size() / ppp);
                p.image(pt.id(), r, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
            }
            if let Some(err) = &st.error {
                if st.tex.is_none() || !st.loading {
                    let c = rect.center();
                    p.rect_filled(rect, round, Color32::from_rgb(16, 16, 21));
                    p.circle_stroke(c - vec2(0.0, 78.0), 30.0, Stroke::new(2.0, t.dim));
                    p.text(c - vec2(0.0, 78.0), Align2::CENTER_CENTER, "!", FontId::proportional(30.0), t.dim);
                    p.text(c - vec2(0.0, 22.0), Align2::CENTER_CENTER, "couldn't open this page", FontId::proportional(22.0), t.fg);
                    p.text(c + vec2(0.0, 10.0), Align2::CENTER_CENTER, draw::trunc(err, 110), FontId::proportional(13.0), t.dim);
                    let mut c2 = ui.new_child(egui::UiBuilder::new().max_rect(Rect::from_center_size(c + vec2(0.0, 58.0), vec2(140.0, 40.0))).layout(egui::Layout::top_down(egui::Align::Center)));
                    retry = draw::button(&mut c2, "Try again", true).clicked();
                }
            }
            // link preview bubble
            if !st.status.is_empty() {
                let g = p.layout_no_wrap(draw::trunc(&st.status, 120), FontId::proportional(12.5), t.fg);
                let br = Rect::from_min_size(pos2(rect.min.x + 8.0, rect.max.y - g.size().y - 18.0), g.size() + vec2(20.0, 10.0));
                p.rect_filled(br, 9.0, Color32::from_rgba_unmultiplied(16, 16, 20, 235));
                p.galley(br.min + vec2(10.0, 5.0), g, t.fg);
            }
        }
        if retry {
            if let Some(b) = &self.tabs[self.cur].browser {
                b.reload();
            }
        }
        self.page_input(ui, rect);
    }

    fn page_input(&mut self, ui: &mut egui::Ui, rect: Rect) {
        let ctx = ui.ctx().clone();
        let overlay = self.menu.is_some() || self.dialog.is_some() || self.pop != Pop::None || self.sugg.len() > 1;
        let resp = ui.interact(rect, Id::new("page"), Sense::click_and_drag());
        let Some(b) = self.tabs[self.cur].browser.clone() else { return };
        let Some(host) = b.host() else { return };
        if resp.hovered() && !overlay {
            ctx.set_cursor_icon(self.tabs[self.cur].st.borrow().cursor);
        }
        let (events, mods_now) = ctx.input(|i| (i.events.clone(), i.modifiers));
        let mods = keys::mods(&mods_now);
        let down_flags = ctx.input(|i| {
            let mut f = 0;
            if i.pointer.primary_down() {
                f |= keys::LEFT_MOUSE;
            }
            if i.pointer.secondary_down() {
                f |= keys::RIGHT_MOUSE;
            }
            if i.pointer.middle_down() {
                f |= keys::MIDDLE_MOUSE;
            }
            f
        });
        let me = |p: Pos2, extra: u32| MouseEvent { x: (p.x - rect.min.x).round() as i32, y: (p.y - rect.min.y).round() as i32, modifiers: mods | extra };
        for ev in &events {
            match ev {
                egui::Event::PointerMoved(p) if !overlay => {
                    let inside = rect.contains(*p);
                    if inside || self.drag_from_page {
                        host.send_mouse_move_event(Some(&me(*p, down_flags)), 0);
                        self.pointer_in_page = true;
                    } else if self.pointer_in_page {
                        host.send_mouse_move_event(Some(&me(*p, 0)), 1);
                        self.pointer_in_page = false;
                    }
                }
                egui::Event::PointerGone if self.pointer_in_page => {
                    host.send_mouse_move_event(Some(&MouseEvent::default()), 1);
                    self.pointer_in_page = false;
                }
                egui::Event::PointerButton { pos, button, pressed, .. } if !overlay => {
                    let inside = rect.contains(*pos);
                    if !(inside || (!pressed && self.drag_from_page)) {
                        continue;
                    }
                    let kind = match button {
                        egui::PointerButton::Primary => MouseButtonType::LEFT,
                        egui::PointerButton::Secondary => MouseButtonType::RIGHT,
                        egui::PointerButton::Middle => MouseButtonType::MIDDLE,
                        egui::PointerButton::Extra1 => {
                            if *pressed {
                                b.go_back();
                            }
                            continue;
                        }
                        egui::PointerButton::Extra2 => {
                            if *pressed {
                                b.go_forward();
                            }
                            continue;
                        }
                    };
                    if *pressed {
                        self.drag_from_page = true;
                        if !self.page_focus || self.editing {
                            self.page_focus = true;
                            self.editing = false;
                            ctx.memory_mut(|m| m.surrender_focus(Id::new("address")));
                        }
                        host.set_focus(1);
                        let (t0, p0, n) = self.last_click;
                        let count = if t0.elapsed() < Duration::from_millis(450) && p0.distance(*pos) < 6.0 { (n % 3) + 1 } else { 1 };
                        self.last_click = (Instant::now(), *pos, count);
                    } else {
                        self.drag_from_page = false;
                    }
                    host.send_mouse_click_event(Some(&me(*pos, down_flags)), kind, (!pressed) as i32, self.last_click.2);
                }
                egui::Event::MouseWheel { unit, delta, modifiers, .. } if !overlay => {
                    let Some(hp) = ctx.input(|i| i.pointer.hover_pos()) else { continue };
                    if !rect.contains(hp) {
                        continue;
                    }
                    if modifiers.ctrl {
                        let z = (host.zoom_level() + if delta.y > 0.0 { 0.5 } else { -0.5 }).clamp(-7.0, 9.0);
                        host.set_zoom_level(z);
                        continue;
                    }
                    let k = match unit {
                        egui::MouseWheelUnit::Line => 100.0,
                        egui::MouseWheelUnit::Page => rect.height(),
                        egui::MouseWheelUnit::Point => 1.0,
                    };
                    let (dx, dy) = if modifiers.shift && delta.x == 0.0 { (delta.y * k, 0.0) } else { (delta.x * k, delta.y * k) };
                    host.send_mouse_wheel_event(Some(&me(hp, 0)), dx.round() as i32, dy.round() as i32);
                }
                _ => {}
            }
        }
        // keyboard → the page (when it has focus)
        if !self.page_focus || self.editing || self.dialog.is_some() || self.find.as_ref().is_some_and(|_| ctx.memory(|m| m.has_focus(Id::new("find")))) {
            return;
        }
        let mut paste_now = false;
        for ev in &events {
            match ev {
                egui::Event::Key { key, pressed, modifiers, .. } => {
                    // the clipboard keys are handled by Copy/Cut/Paste below
                    if modifiers.ctrl && matches!(key, Key::C | Key::X | Key::V) {
                        if *pressed && *key == Key::V && !self.paste_text_only {
                            paste_now = true;
                        }
                        continue;
                    }
                    let Some(vk) = keys::vk(*key) else { continue };
                    let m = keys::mods(modifiers);
                    send_key(&b, vk, m, *pressed);
                    if *pressed && *key == Key::Enter {
                        send_char(&b, 13, m);
                    }
                }
                egui::Event::Text(s) => {
                    for u in s.encode_utf16() {
                        if u >= 32 {
                            send_char(&b, u, mods);
                        }
                    }
                }
                egui::Event::Copy => self.copy_selection(false),
                egui::Event::Cut => self.copy_selection(true),
                egui::Event::Paste(text) if self.paste_text_only => {
                    host.ime_commit_text(Some(&text.as_str().into()), None, 0);
                }
                _ => {}
            }
        }
        if paste_now {
            self.start_paste();
        }
    }

    fn overlays(&mut self, ui: &mut egui::Ui, full: Rect) {
        let t = th();
        let ctx = ui.ctx().clone();
        let (strip_h, bar_h) = dims();

        // right-click menus (page and tabs)
        if let Some(m) = &self.menu {
            let mut chosen = None;
            let pos = pos2(m.pos.x.min(full.max.x - 240.0), m.pos.y);
            let area = egui::Area::new(Id::new("ctxmenu")).fixed_pos(pos).order(egui::Order::Foreground).show(&ctx, |ui| {
                pop_in(ui, "menu-open");
                popup_frame().show(ui, |ui| {
                    ui.set_min_width(220.0);
                    ui.spacing_mut().item_spacing.y = 2.0;
                    for (label, act) in &m.items {
                        match act {
                            None => separator(ui),
                            Some(a) => {
                                if menu_item(ui, label, "", 220.0) {
                                    chosen = Some(a.clone());
                                }
                            }
                        }
                    }
                });
            });
            let clicked_out = ctx.input(|i| i.pointer.any_pressed()) && !area.response.contains_pointer() && !area.response.hovered();
            if let Some(a) = chosen {
                self.menu = None;
                self.act(a);
            } else if clicked_out && area.response.rect.width() > 1.0 {
                self.menu = None;
            }
        }

        // popovers under the toolbar
        let anchor_right = full.max.x - 10.0;
        let top = full.min.y + strip_h + bar_h - 4.0;
        let outside = |area: &egui::InnerResponse<()>| ctx.input(|i| i.pointer.any_pressed()) && !area.response.contains_pointer() && !ctx.input(|i| i.pointer.hover_pos()).is_some_and(|p| p.y < top);
        match self.pop {
            Pop::Menu => {
                let mut close = false;
                let mut go: Option<&str> = None;
                let area = egui::Area::new(Id::new("mainmenu")).pivot(Align2::RIGHT_TOP).fixed_pos(pos2(anchor_right, top)).order(egui::Order::Foreground).show(&ctx, |ui| {
                    pop_in(ui, "pop-open");
                    popup_frame().show(ui, |ui| {
                        ui.set_min_width(250.0);
                        ui.spacing_mut().item_spacing.y = 1.0;
                        if menu_item(ui, "New tab", "Ctrl+T", 250.0) {
                            self.new_tab("", true);
                            close = true;
                        }
                        if menu_item(ui, "New private tab", "Ctrl+Shift+N", 250.0) {
                            self.new_tab_ext("", true, true);
                            close = true;
                        }
                        if !self.closed.is_empty() && menu_item(ui, "Reopen closed tab", "Ctrl+Shift+T", 250.0) {
                            if let Some(u) = self.closed.pop() {
                                self.new_tab(&u, true);
                            }
                            close = true;
                        }
                        separator(ui);
                        if self.tabs[self.cur].browser.is_some() && menu_item(ui, "Find in page", "Ctrl+F", 250.0) {
                            self.find = Some(String::new());
                            close = true;
                        }
                        // zoom row
                        let host = self.tabs[self.cur].host();
                        if let Some(h) = &host {
                            let z = h.zoom_level();
                            ui.horizontal(|ui| {
                                ui.add_space(10.0);
                                ui.label(egui::RichText::new("Zoom").size(13.5));
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    ui.add_space(4.0);
                                    if ui.button("+").clicked() {
                                        h.set_zoom_level((z + 0.5).min(9.0));
                                    }
                                    ui.label(format!("{:.0}%", 1.2f64.powf(z) * 100.0));
                                    if ui.button("−").clicked() {
                                        h.set_zoom_level((z - 0.5).max(-7.0));
                                    }
                                });
                            });
                        }
                        separator(ui);
                        if menu_item(ui, "Bookmarks", "", 250.0) {
                            go = Some("bookmarks");
                        }
                        if menu_item(ui, "History", "Ctrl+H", 250.0) {
                            go = Some("history");
                        }
                        if menu_item(ui, "Downloads", "Ctrl+J", 250.0) {
                            go = Some("downloads");
                        }
                        if menu_item(ui, "Settings", ":settings", 250.0) {
                            go = Some("settings");
                        }
                        separator(ui);
                        if menu_item(ui, "Delete cookies & history", "Ctrl+Shift+Del", 250.0) {
                            self.clear_data();
                            close = true;
                        }
                        ui.add_space(2.0);
                        ui.horizontal(|ui| {
                            ui.add_space(10.0);
                            ui.label(egui::RichText::new(format!("weep {} · Chromium {}", env!("CARGO_PKG_VERSION"), crate::CHROMIUM)).size(11.5).color(t.dim));
                        });
                    });
                });
                if let Some(g) = go {
                    self.open_internal(g);
                    close = true;
                }
                if (close || outside(&area)) && self.pop == Pop::Menu {
                    self.pop = Pop::None;
                }
            }
            Pop::Downloads => {
                let mut all = false;
                let area = egui::Area::new(Id::new("downloads")).pivot(Align2::RIGHT_TOP).fixed_pos(pos2(anchor_right - 36.0, top)).order(egui::Order::Foreground).show(&ctx, |ui| {
                    pop_in(ui, "pop-open");
                    popup_frame().show(ui, |ui| {
                        ui.set_width(330.0);
                        ui.label(egui::RichText::new("Downloads").size(15.0).strong());
                        ui.add_space(4.0);
                        for d in self.downloads.iter().take(6) {
                            download_row(ui, d, 330.0);
                        }
                        ui.add_space(4.0);
                        ui.horizontal(|ui| {
                            if ui.button("Open folder").clicked() {
                                let _ = std::process::Command::new("xdg-open").arg(engine::downloads_dir()).spawn();
                            }
                            if ui.button("Show all").clicked() {
                                all = true;
                            }
                        });
                    });
                });
                if all {
                    self.pop = Pop::None;
                    self.open_internal("downloads");
                } else if outside(&area) {
                    self.pop = Pop::None;
                }
            }
            Pop::Shield => {
                let url = self.tabs[self.cur].url();
                let site = block::site_of(&host_of(&url)).to_string();
                let blocked = self.tabs[self.cur].blocked();
                let mut toggle = false;
                let area = egui::Area::new(Id::new("shield")).pivot(Align2::RIGHT_TOP).fixed_pos(pos2(anchor_right - 60.0, top)).order(egui::Order::Foreground).show(&ctx, |ui| {
                    pop_in(ui, "pop-open");
                    popup_frame().inner_margin(14).show(ui, |ui| {
                        ui.set_width(290.0);
                        ui.horizontal(|ui| {
                            let (r, _) = ui.allocate_exact_size(vec2(34.0, 34.0), Sense::hover());
                            draw::shield_icon(ui.painter(), r.shrink(6.0), t.accent, blocked > 0);
                            ui.vertical(|ui| {
                                ui.label(egui::RichText::new(if site.is_empty() { "weep shield".to_string() } else { site.clone() }).size(15.0).strong());
                                ui.label(egui::RichText::new(format!("{blocked} trackers & ads blocked here")).color(t.dim).size(12.5));
                            });
                        });
                        ui.add_space(8.0);
                        let cfg = settings::get();
                        for (on, what) in [
                            (cfg.block_third_party_cookies, "third-party cookies blocked"),
                            (cfg.do_not_track, "Do Not Track sent"),
                            (cfg.https_only, "HTTPS only"),
                            (true, "WebRTC can't reveal your IP"),
                        ] {
                            ui.horizontal(|ui| {
                                let (r, _) = ui.allocate_exact_size(vec2(16.0, 16.0), Sense::hover());
                                if on {
                                    draw::check(ui.painter(), r.center(), 4.5, Color32::from_rgb(110, 220, 150), 1.8);
                                } else {
                                    draw::cross(ui.painter(), r.shrink(4.5), t.dim, 1.5);
                                }
                                ui.label(egui::RichText::new(what).size(12.5).color(if on { t.fg } else { t.dim }));
                            });
                        }
                        ui.add_space(8.0);
                        if !site.is_empty() && block::enabled() {
                            let off = block::allowed_sites().read().unwrap().contains(&site);
                            ui.horizontal(|ui| {
                                ui.label(egui::RichText::new(format!("Block trackers on {site}")).size(13.0));
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    let mut on = !off;
                                    if draw::toggle(ui, "shield-site", &mut on) {
                                        toggle = true;
                                    }
                                });
                            });
                        } else if !block::enabled() {
                            ui.label(egui::RichText::new("Blocking is off in :settings").color(t.dim).size(12.5));
                        }
                    });
                });
                if toggle {
                    block::toggle_site(&site);
                    if let Some(b) = &self.tabs[self.cur].browser {
                        b.reload();
                    }
                } else if outside(&area) {
                    self.pop = Pop::None;
                }
            }
            Pop::None => {}
        }

        // find bar
        if let Some(q) = &mut self.find {
            let mut close = false;
            let mut search: Option<(String, bool)> = None;
            egui::Area::new(Id::new("findbar")).pivot(Align2::RIGHT_TOP).fixed_pos(pos2(full.max.x - 20.0, top + 10.0)).order(egui::Order::Foreground).show(&ctx, |ui| {
                pop_in(ui, "find-open");
                popup_frame().show(ui, |ui| {
                    ui.horizontal(|ui| {
                        let r = ui.add(egui::TextEdit::singleline(q).id(Id::new("find")).hint_text("Find in page").desired_width(200.0));
                        if !r.has_focus() && !r.lost_focus() && !ctx.input(|i| i.pointer.any_pressed()) {
                            r.request_focus();
                        }
                        if r.changed() {
                            search = Some((q.clone(), true));
                        }
                        if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                            search = Some((q.clone(), !ui.input(|i| i.modifiers.shift)));
                            r.request_focus();
                        }
                        if ui.button("↑").clicked() {
                            search = Some((q.clone(), false));
                        }
                        if ui.button("↓").clicked() {
                            search = Some((q.clone(), true));
                        }
                        if ui.button("✕").clicked() {
                            close = true;
                        }
                    });
                });
            });
            let host = self.tabs[self.cur].host();
            if let (Some((text, fwd)), Some(h)) = (search, &host) {
                if text.is_empty() {
                    h.stop_finding(1);
                } else {
                    h.find(Some(&text.as_str().into()), fwd as i32, 0, 1);
                }
            }
            if close {
                if let Some(h) = &host {
                    h.stop_finding(1);
                }
                self.find = None;
            }
        }

        // alert / confirm / prompt
        let mut done: Option<(bool, String)> = None;
        if let Some(d) = &mut self.dialog {
            let p = ui.painter();
            p.rect_filled(self.page_rect, 12.0, Color32::from_black_alpha(120));
            egui::Area::new(Id::new("jsdialog")).pivot(Align2::CENTER_TOP).fixed_pos(pos2(self.page_rect.center().x, self.page_rect.min.y + 40.0)).order(egui::Order::Foreground).show(&ctx, |ui| {
                popup_frame().inner_margin(18).show(ui, |ui| {
                    ui.set_width(420.0);
                    let who = if d.kind == 3 { "Leave this page?".to_string() } else { format!("{} says", host_of(&d.origin)) };
                    ui.label(egui::RichText::new(who).size(15.0).strong());
                    ui.add_space(6.0);
                    ui.label(draw::trunc(&d.text, 600));
                    if d.kind == 2 {
                        ui.add_space(6.0);
                        let r = ui.add(egui::TextEdit::singleline(&mut d.input).desired_width(f32::INFINITY));
                        r.request_focus();
                    }
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        if draw::button(ui, if d.kind == 3 { "Leave" } else { "OK" }, true).clicked() || ui.input(|i| i.key_pressed(Key::Enter)) {
                            done = Some((true, d.input.clone()));
                        }
                        if d.kind != 0 && (draw::button(ui, if d.kind == 3 { "Stay" } else { "Cancel" }, false).clicked() || ui.input(|i| i.key_pressed(Key::Escape))) {
                            done = Some((false, String::new()));
                        }
                    });
                });
            });
        }
        if let Some((ok, text)) = done {
            if let Some(d) = self.dialog.take() {
                d.cb.cont(ok as i32, Some(&text.as_str().into()));
            }
        }
    }

    fn draw_toasts(&mut self, ui: &mut egui::Ui, full: Rect) {
        let t = th();
        let p = ui.ctx().layer_painter(egui::LayerId::new(egui::Order::Tooltip, Id::new("toasts")));
        let mut y = full.max.y - 24.0;
        for (msg, at) in self.toasts.iter().rev() {
            let age = at.elapsed().as_secs_f32();
            let k = if draw::motion() { ease_out(age / 0.25).min(ease_out((3.2 - age) / 0.3)) } else { 1.0 };
            let g = p.layout_no_wrap(msg.clone(), FontId::proportional(13.5), t.fg);
            let size = g.size() + vec2(36.0, 18.0);
            let r = Rect::from_min_size(pos2(full.center().x - size.x / 2.0, y - size.y + (1.0 - k) * 16.0), size);
            p.rect_filled(r.translate(vec2(0.0, 4.0)), 14.0, Color32::from_black_alpha((90.0 * k) as u8));
            p.rect_filled(r, 14.0, Color32::from_rgba_unmultiplied(30, 30, 38, (245.0 * k) as u8));
            p.rect_stroke(r, 14.0, Stroke::new(1.0, t.accent.gamma_multiply(0.4 * k)), StrokeKind::Inside);
            p.circle_filled(pos2(r.min.x + 16.0, r.center().y), 3.5, t.accent.gamma_multiply(k));
            p.galley(r.min + vec2(26.0, 9.0), g, t.fg.gamma_multiply(k));
            y -= size.y + 8.0;
        }
    }
}

pub fn download_row(ui: &mut egui::Ui, d: &Download, w: f32) {
    let t = th();
    let (r, resp) = ui.allocate_exact_size(vec2(w, 46.0), Sense::click());
    if resp.hovered() {
        ui.painter().rect_filled(r, 8.0, Color32::from_white_alpha(10));
    }
    let ic = Rect::from_center_size(pos2(r.min.x + 20.0, r.center().y), vec2(16.0, 16.0));
    draw::download_icon(ui.painter(), ic, if d.done { Color32::from_rgb(110, 220, 150) } else { t.dim });
    ui.painter().text(pos2(r.min.x + 40.0, r.min.y + 9.0), Align2::LEFT_TOP, draw::trunc(&d.name, 40), FontId::proportional(13.0), t.fg);
    let sub = if d.failed { "failed".to_string() } else if d.done { "done — click to open".to_string() } else { format!("{}%", d.percent.max(0)) };
    ui.painter().text(pos2(r.min.x + 40.0, r.max.y - 9.0), Align2::LEFT_BOTTOM, sub, FontId::proportional(11.5), if d.failed { Color32::from_rgb(255, 120, 120) } else { t.dim });
    if !d.done && !d.failed {
        let bar = Rect::from_min_size(pos2(r.max.x - 110.0, r.center().y + 6.0), vec2(100.0, 3.0));
        ui.painter().rect_filled(bar, 1.5, Color32::from_white_alpha(20));
        let f = draw::glide(ui.ctx(), ("dl", d.id), d.percent.max(0) as f32 / 100.0, 0.3);
        ui.painter().rect_filled(Rect::from_min_size(bar.min, vec2(bar.width() * f, 3.0)), 1.5, t.accent);
    }
    if resp.clicked() && d.done {
        let _ = std::process::Command::new("xdg-open").arg(&d.path).spawn();
    }
}

// ───────────── session ─────────────

fn session_json(tabs: &[Tab], cur: usize) -> String {
    // private tabs are never written down
    let kept: Vec<&Tab> = tabs.iter().filter(|t| !t.private && !t.url().is_empty()).collect();
    let cur_id = tabs.get(cur).map(|t| t.id);
    let cur = kept.iter().position(|t| Some(t.id) == cur_id).unwrap_or(0);
    let list: Vec<serde_json::Value> = kept.iter().map(|t| serde_json::json!({ "url": t.url(), "pinned": t.pinned })).collect();
    serde_json::json!({ "tabs": list, "current": cur }).to_string()
}

fn load_session() -> Option<(Vec<(String, bool)>, usize)> {
    if std::env::var_os("WEEP_NO_SESSION").is_some() {
        return None;
    }
    let s = std::fs::read_to_string(crate::data_dir().join("session.json")).ok()?;
    let v: serde_json::Value = serde_json::from_str(&s).ok()?;
    let tabs: Vec<(String, bool)> = v["tabs"]
        .as_array()?
        .iter()
        .filter_map(|x| match x {
            // old sessions: plain URLs
            serde_json::Value::String(u) => Some((u.clone(), false)),
            o => Some((o["url"].as_str()?.to_string(), o["pinned"].as_bool().unwrap_or(false))),
        })
        .collect();
    if tabs.is_empty() {
        return None;
    }
    Some((tabs, v["current"].as_u64().unwrap_or(0) as usize))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn urls() {
        let d = "https://duckduckgo.com/?q=%s";
        assert_eq!(to_url_with("github.com", d), "https://github.com");
        assert_eq!(to_url_with("localhost:8080", d), "http://localhost:8080");
        assert_eq!(to_url_with("rust lang", d), "https://duckduckgo.com/?q=rust+lang");
        assert_eq!(to_url_with("a&b", d), "https://duckduckgo.com/?q=a%26b");
        assert_eq!(to_url_with("https://x.org/a b", d), "https://x.org/a b");
        assert_eq!(to_url_with("weep:settings", d), "weep:settings");
        assert_eq!(to_url_with("rust", "https://search.brave.com/search?q=%s"), "https://search.brave.com/search?q=rust");
        assert_eq!(host_of("https://www.github.com/rust"), "github.com");
        assert_eq!(command_url(":settings").as_deref(), Some("weep:settings"));
        assert_eq!(command_url("settings"), None);
    }
}
