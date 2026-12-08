//! Ad & tracker blocking: domain rules (`||host^`) from EasyList + EasyPrivacy,
//! kept as a hash set (a few MB) and checked for every request.
//! Lists are cached in ~/.cache/weep and refreshed every 4 days.

use cef::*;
use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::{atomic::{AtomicU64, Ordering}, Mutex, OnceLock, RwLock},
    time::{Duration, SystemTime},
};

const LISTS: &[(&str, &str)] = &[
    ("easylist.txt", "https://easylist.to/easylist/easylist.txt"),
    ("easyprivacy.txt", "https://easylist.to/easylist/easyprivacy.txt"),
];

#[derive(Default)]
pub struct Rules {
    block: HashSet<Box<str>>,
    allow: HashSet<Box<str>>,
}

static RULES: OnceLock<RwLock<Rules>> = OnceLock::new();
/// blocked requests per browser id
static COUNTS: OnceLock<Mutex<HashMap<i32, u32>>> = OnceLock::new();
pub static TOTAL: AtomicU64 = AtomicU64::new(0);
static ENABLED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

/// The global on/off switch (settings → block ads & trackers).
pub fn set_enabled(on: bool) {
    ENABLED.store(on, std::sync::atomic::Ordering::Relaxed);
}

pub fn enabled() -> bool {
    ENABLED.load(std::sync::atomic::Ordering::Relaxed)
}
static OFF: OnceLock<RwLock<HashSet<String>>> = OnceLock::new();

fn rules() -> &'static RwLock<Rules> {
    RULES.get_or_init(Default::default)
}

pub fn blocked_on(browser_id: i32) -> u32 {
    COUNTS.get().and_then(|c| c.lock().unwrap().get(&browser_id).copied()).unwrap_or(0)
}

pub fn reset(browser_id: i32) {
    if let Some(c) = COUNTS.get() {
        c.lock().unwrap().remove(&browser_id);
    }
}

/// Sites where the user turned blocking off.
pub fn allowed_sites() -> &'static RwLock<HashSet<String>> {
    OFF.get_or_init(|| {
        let s = std::fs::read_to_string(crate::data_dir().join("unblocked-sites")).unwrap_or_default();
        RwLock::new(s.lines().map(|l| l.trim().to_string()).filter(|l| !l.is_empty()).collect())
    })
}

pub fn toggle_site(host: &str) -> bool {
    let mut s = allowed_sites().write().unwrap();
    let off = if s.remove(host) {
        false
    } else {
        s.insert(host.to_string());
        true
    };
    let mut v: Vec<&String> = s.iter().collect();
    v.sort();
    let _ = std::fs::write(crate::data_dir().join("unblocked-sites"), v.iter().map(|x| format!("{x}\n")).collect::<String>());
    off
}

pub fn rule_count() -> usize {
    rules().read().unwrap().block.len()
}

/// `||ads.example.com^` (optionally `$third-party`, `$script`…) → "ads.example.com".
/// Rules with paths, wildcards or domain-limited options are skipped.
fn host_rule(line: &str) -> Option<(&str, bool)> {
    let (allow, rest) = match line.strip_prefix("@@") {
        Some(r) => (true, r),
        None => (false, line),
    };
    let rest = rest.strip_prefix("||")?;
    let (pat, opts) = match rest.split_once('$') {
        Some((p, o)) => (p, o),
        None => (rest, ""),
    };
    let host = pat.strip_suffix('^').or_else(|| pat.strip_suffix("^|"))?;
    if host.is_empty() || host.contains(['/', '*', '^', '|']) || !host.contains('.') {
        return None;
    }
    // rules for only some sites / some request kinds: skip (we can't tell those apart cheaply)
    if opts.split(',').any(|o| o.starts_with("domain=") || o.starts_with("~") || o == "popup" || o == "document" || o.starts_with("csp") || o.starts_with("redirect") || o.starts_with("removeparam")) {
        return None;
    }
    Some((host, allow))
}

fn parse(text: &str, r: &mut Rules) {
    for l in text.lines() {
        let l = l.trim();
        if l.starts_with('!') || l.starts_with('[') || l.contains("##") || l.contains("#@#") || l.contains("#?#") {
            continue;
        }
        if let Some((h, allow)) = host_rule(l) {
            let h: Box<str> = h.to_ascii_lowercase().into();
            if allow {
                r.allow.insert(h);
            } else {
                r.block.insert(h);
            }
        }
    }
}

fn cache_dir() -> PathBuf {
    let base = std::env::var_os("XDG_CACHE_HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".cache"));
    base.join("weep")
}

/// Load cached lists now, fetch fresh ones in the background when old.
pub fn start() {
    std::thread::spawn(|| {
        let dir = cache_dir();
        let _ = std::fs::create_dir_all(&dir);
        let load = || {
            let mut r = Rules::default();
            for (f, _) in LISTS {
                if let Ok(t) = std::fs::read_to_string(dir.join(f)) {
                    parse(&t, &mut r);
                }
            }
            r.block.shrink_to_fit();
            *rules().write().unwrap() = r;
        };
        load();
        let stale = LISTS.iter().any(|(f, _)| {
            std::fs::metadata(dir.join(f)).and_then(|m| m.modified()).map(|t| SystemTime::now().duration_since(t).unwrap_or_default() > Duration::from_secs(4 * 86400)).unwrap_or(true)
        });
        if stale {
            let mut got = false;
            for (f, url) in LISTS {
                let out = std::process::Command::new("curl").args(["-fsSL", "--max-time", "60", "--max-filesize", "33554432", url]).output();
                match out {
                    Ok(o) if o.status.success() && o.stdout.len() > 1000 => {
                        let _ = std::fs::write(dir.join(f), &o.stdout);
                        got = true;
                    }
                    Ok(o) => eprintln!("weep: couldn't update {f}: {}", String::from_utf8_lossy(&o.stderr).trim()),
                    Err(e) => eprintln!("weep: couldn't update {f}: {e}"),
                }
            }
            if got {
                load();
            }
        }
    });
}

fn host_of(url: &str) -> &str {
    let rest = url.split_once("://").map(|x| x.1).unwrap_or(url);
    let hostport = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = hostport.rsplit_once('@').map(|x| x.1).unwrap_or(hostport);
    host.split(':').next().unwrap_or("")
}

/// "a.b.example.com" → "example.com"-ish (good enough to tell first from third party).
pub fn site_of(host: &str) -> &str {
    let labels: Vec<&str> = host.split('.').collect();
    let n = labels.len();
    if n <= 2 {
        return host;
    }
    // co.uk, com.pl, org.au …
    let take = if labels[n - 1].len() == 2 && ["co", "com", "org", "net", "gov", "edu", "ac"].contains(&labels[n - 2]) { 3 } else { 2 };
    let skip: usize = labels[..n - take].iter().map(|l| l.len() + 1).sum();
    &host[skip..]
}

pub fn should_block(url: &str, page: &str) -> bool {
    if !enabled() || !url.starts_with("http") && !url.starts_with("ws") {
        return false;
    }
    let host = host_of(url).to_ascii_lowercase();
    let page_host = host_of(page).to_ascii_lowercase();
    if !page_host.is_empty() && allowed_sites().read().unwrap().contains(site_of(&page_host)) {
        return false;
    }
    let r = rules().read().unwrap();
    let mut h: &str = &host;
    loop {
        if r.allow.contains(h) {
            return false;
        }
        if r.block.contains(h) {
            return true;
        }
        match h.split_once('.') {
            Some((_, rest)) if rest.contains('.') => h = rest,
            _ => return false,
        }
    }
}

wrap_resource_request_handler! {
    pub struct Blocker {}
    impl ResourceRequestHandler {
        fn on_before_resource_load(&self, browser: Option<&mut Browser>, frame: Option<&mut Frame>, request: Option<&mut Request>, _cb: Option<&mut Callback>) -> ReturnValue {
            let Some(req) = request else { return ReturnValue::CONTINUE };
            // never block the page the user asked for
            if req.resource_type() == ResourceType::MAIN_FRAME {
                return ReturnValue::CONTINUE;
            }
            let url = crate::engine::uf(&req.url());
            let page = frame.map(|f| crate::engine::uf(&f.url())).unwrap_or_default();
            if should_block(&url, &page) {
                if let Some(b) = browser {
                    *COUNTS.get_or_init(Default::default).lock().unwrap().entry(b.identifier()).or_default() += 1;
                }
                TOTAL.fetch_add(1, Ordering::Relaxed);
                if let Some(c) = crate::engine::CTX.get() {
                    c.request_repaint();
                }
                return ReturnValue::CANCEL;
            }
            ReturnValue::CONTINUE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rules() {
        assert_eq!(host_rule("||ads.example.com^"), Some(("ads.example.com", false)));
        assert_eq!(host_rule("||ads.example.com^$third-party"), Some(("ads.example.com", false)));
        assert_eq!(host_rule("@@||ok.example.com^"), Some(("ok.example.com", true)));
        assert_eq!(host_rule("||example.com/ads/*"), None);
        assert_eq!(host_rule("||x.com^$domain=a.com"), None);
        let mut r = Rules::default();
        parse("! comment\n||tracker.net^\n@@||good.tracker.net^\nexample.com##.ad\n", &mut r);
        *super::rules().write().unwrap() = r;
        assert!(should_block("https://a.tracker.net/x.js", "https://news.com/"));
        assert!(!should_block("https://good.tracker.net/x.js", "https://news.com/"));
        assert!(!should_block("https://news.com/x.js", "https://news.com/"));
        assert_eq!(host_of("https://user@a.b.com:443/p?q"), "a.b.com");
        assert_eq!(site_of("www.bbc.co.uk"), "bbc.co.uk");
        assert_eq!(site_of("a.b.github.com"), "github.com");
    }
}
