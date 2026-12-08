//! Everything you can change in weep: chosen in the setup wizard, changed in
//! `:settings`, kept in ~/.local/share/weep/settings.json.

use serde::{Deserialize, Serialize};
use std::cell::RefCell;

#[derive(Clone, Serialize, Deserialize, PartialEq)]
pub struct Shortcut {
    pub name: String,
    pub url: String,
}

#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Debug)]
#[serde(rename_all = "lowercase")]
pub enum Memory {
    /// GPU drawing, tabs never sleep
    Performance,
    /// software drawing, background tabs sleep after a few minutes
    Balanced,
    /// + one shared page process for all sites, tabs sleep after a minute
    Saver,
}

#[derive(Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Settings {
    pub wizard_done: bool,
    /// your name, for the new-tab greeting (optional)
    pub name: String,
    pub engine: String,
    /// for engine "custom": a URL with %s where the search goes
    pub custom_search: String,
    pub shortcuts: Vec<Shortcut>,
    pub memory: Memory,
    /// background tabs sleep after this many minutes (0 = never)
    pub sleep_minutes: u32,
    pub block_ads: bool,
    pub https_only: bool,
    pub block_third_party_cookies: bool,
    pub do_not_track: bool,
    pub javascript: bool,
    pub history: bool,
    pub suggestions: bool,
    pub clear_on_exit: bool,
    pub restore_session: bool,
    /// "crywm" = follow crywm's theme, else "#rrggbb"
    pub accent: String,
    pub compact: bool,
    pub motion: bool,
    pub ntp_clock: bool,
    pub ntp_stats: bool,
    /// "aurora" | "glow" | "plain"
    pub ntp_background: String,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            wizard_done: false,
            name: String::new(),
            engine: "ddg".into(),
            custom_search: String::new(),
            shortcuts: default_shortcuts(),
            memory: Memory::Balanced,
            sleep_minutes: 5,
            block_ads: true,
            https_only: true,
            block_third_party_cookies: true,
            do_not_track: true,
            javascript: true,
            history: true,
            suggestions: true,
            clear_on_exit: false,
            restore_session: true,
            accent: "crywm".into(),
            compact: false,
            motion: true,
            ntp_clock: true,
            ntp_stats: true,
            ntp_background: "aurora".into(),
        }
    }
}

pub fn default_shortcuts() -> Vec<Shortcut> {
    [("GitHub", "https://github.com"), ("YouTube", "https://www.youtube.com"), ("Wikipedia", "https://en.wikipedia.org"), ("Reddit", "https://www.reddit.com"), ("Gentoo Wiki", "https://wiki.gentoo.org"), ("crates.io", "https://crates.io")]
        .iter()
        .map(|(a, b)| Shortcut { name: a.to_string(), url: b.to_string() })
        .collect()
}

/// Sites offered in the wizard's shortcut step.
pub const POPULAR: &[(&str, &str)] = &[
    ("GitHub", "https://github.com"),
    ("YouTube", "https://www.youtube.com"),
    ("Wikipedia", "https://en.wikipedia.org"),
    ("Reddit", "https://www.reddit.com"),
    ("Gentoo Wiki", "https://wiki.gentoo.org"),
    ("crates.io", "https://crates.io"),
    ("Arch Wiki", "https://wiki.archlinux.org"),
    ("Hacker News", "https://news.ycombinator.com"),
    ("Stack Overflow", "https://stackoverflow.com"),
    ("Proton Mail", "https://mail.proton.me"),
    ("Twitch", "https://www.twitch.tv"),
    ("X", "https://x.com"),
    ("Discord", "https://discord.com/app"),
    ("Spotify", "https://open.spotify.com"),
    ("Netflix", "https://www.netflix.com"),
    ("Amazon", "https://www.amazon.com"),
];

pub struct Engine {
    pub id: &'static str,
    pub name: &'static str,
    pub host: &'static str,
    pub url: &'static str,
    pub blurb: &'static str,
    /// 0 tracks you … 3 no tracking
    pub privacy: u8,
}

pub const ENGINES: &[Engine] = &[
    Engine { id: "ddg", name: "DuckDuckGo", host: "duckduckgo.com", url: "https://duckduckgo.com/?q=%s", blurb: "no tracking, no profile", privacy: 3 },
    Engine { id: "brave", name: "Brave Search", host: "search.brave.com", url: "https://search.brave.com/search?q=%s", blurb: "own index, no tracking", privacy: 3 },
    Engine { id: "startpage", name: "Startpage", host: "www.startpage.com", url: "https://www.startpage.com/do/search?q=%s", blurb: "Google results, anonymised", privacy: 3 },
    Engine { id: "mojeek", name: "Mojeek", host: "www.mojeek.com", url: "https://www.mojeek.com/search?q=%s", blurb: "independent index, no tracking", privacy: 3 },
    Engine { id: "qwant", name: "Qwant", host: "www.qwant.com", url: "https://www.qwant.com/?q=%s", blurb: "European, no tracking", privacy: 2 },
    Engine { id: "ecosia", name: "Ecosia", host: "www.ecosia.org", url: "https://www.ecosia.org/search?q=%s", blurb: "plants trees, light tracking", privacy: 2 },
    Engine { id: "bing", name: "Bing", host: "www.bing.com", url: "https://www.bing.com/search?q=%s", blurb: "Microsoft, tracks searches", privacy: 0 },
    Engine { id: "google", name: "Google", host: "www.google.com", url: "https://www.google.com/search?q=%s", blurb: "best results, tracks you most", privacy: 0 },
];

pub const ACCENTS: &[(&str, &str)] = &[
    ("crywm", "crywm"),
    ("#8b7cf6", "lavender"),
    ("#5eb3ff", "sky"),
    ("#4fd1a5", "mint"),
    ("#f472b6", "rose"),
    ("#fb923c", "ember"),
    ("#facc15", "gold"),
    ("#f87171", "coral"),
];

thread_local! {
    static CFG: RefCell<Option<Settings>> = const { RefCell::new(None) };
}

fn path() -> std::path::PathBuf {
    crate::data_dir().join("settings.json")
}

fn load() -> Settings {
    if let Some(s) = std::fs::read_to_string(path()).ok().and_then(|s| serde_json::from_str::<Settings>(&s).ok()) {
        return s;
    }
    // first start: keep shortcuts someone already edited in the old shortcuts.txt
    let mut s = Settings::default();
    if let Ok(t) = std::fs::read_to_string(crate::data_dir().join("shortcuts.txt")) {
        let v: Vec<Shortcut> = t
            .lines()
            .filter_map(|l| l.split_once('|'))
            .map(|(a, b)| Shortcut { name: a.trim().into(), url: b.trim().into() })
            .filter(|x| !x.name.is_empty() && !x.url.is_empty())
            .collect();
        if !v.is_empty() {
            s.shortcuts = v;
        }
    }
    s
}

/// Read the settings.
pub fn get() -> Settings {
    CFG.with(|c| c.borrow_mut().get_or_insert_with(load).clone())
}

/// Look at one value without cloning everything.
pub fn with<R>(f: impl FnOnce(&Settings) -> R) -> R {
    CFG.with(|c| f(c.borrow_mut().get_or_insert_with(load)))
}

/// Change and save.
pub fn update(f: impl FnOnce(&mut Settings)) {
    let changed = CFG.with(|c| {
        let mut c = c.borrow_mut();
        let s = c.get_or_insert_with(load);
        let before = s.clone();
        f(s);
        if *s == before {
            return None;
        }
        if let Ok(j) = serde_json::to_string_pretty(&*s) {
            let tmp = path().with_extension("tmp");
            if std::fs::write(&tmp, j).is_ok() {
                let _ = std::fs::rename(&tmp, path());
            }
        }
        Some((before, s.clone()))
    });
    // (outside the borrow: these read the settings again)
    if let Some((before, s)) = changed {
        if s.block_ads != before.block_ads {
            crate::block::set_enabled(s.block_ads);
        }
        let prefs = (s.https_only, s.block_third_party_cookies, s.do_not_track, s.javascript);
        if prefs != (before.https_only, before.block_third_party_cookies, before.do_not_track, before.javascript) {
            crate::privacy::apply_prefs();
        }
    }
}

impl Settings {
    pub fn engine(&self) -> &'static Engine {
        ENGINES.iter().find(|e| e.id == self.engine).unwrap_or(&ENGINES[0])
    }
    pub fn engine_name(&self) -> String {
        if self.engine == "custom" { host_only(&self.custom_search) } else { self.engine().name.to_string() }
    }
    pub fn search_template(&self) -> String {
        if self.engine == "custom" && self.custom_search.contains("%s") {
            self.custom_search.clone()
        } else {
            self.engine().url.to_string()
        }
    }
}

fn host_only(u: &str) -> String {
    let rest = u.split_once("://").map(|x| x.1).unwrap_or(u);
    rest.split(['/', '?', '#']).next().unwrap_or("").trim_start_matches("www.").to_string()
}

/// Percent-encode a search query into a %s template.
pub fn search_url(template: &str, q: &str) -> String {
    let mut enc = String::new();
    for b in q.trim().bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => enc.push(b as char),
            b' ' => enc.push('+'),
            _ => enc.push_str(&format!("%{b:02X}")),
        }
    }
    if template.contains("%s") { template.replace("%s", &enc) } else { format!("{template}{enc}") }
}

/// The memory mode weep was started with (switches can't change while running).
pub fn started_memory() -> Memory {
    static M: std::sync::OnceLock<Memory> = std::sync::OnceLock::new();
    *M.get_or_init(|| with(|s| s.memory))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn search() {
        assert_eq!(search_url("https://x.org/?q=%s", "a b&c"), "https://x.org/?q=a+b%26c");
        assert_eq!(search_url("https://x.org/?q=", "rust"), "https://x.org/?q=rust");
        assert_eq!(search_url("https://x.org/?q=%s", "https://a.b/c"), "https://x.org/?q=https%3A%2F%2Fa.b%2Fc");
    }
}
