//! Site icons — the real logos on new-tab tiles, tabs and the setup wizard.
//!
//! Tiles and search engines: fetched once straight from the site itself (never
//! through a Google/DuckDuckGo icon proxy, which would learn your shortcuts),
//! cached in ~/.cache/weep/icons. Tabs: the favicon Chromium already loaded for
//! the page, so visiting a site makes no extra request.

use std::{
    cell::RefCell,
    collections::HashMap,
    path::PathBuf,
    sync::Mutex,
    time::{Duration, SystemTime},
};

const SIZE: u32 = 64;

enum Slot {
    Pending,
    Ready(egui::TextureHandle, u32),
    Missing,
}

/// Icons for the search engines and the wizard's sites ship inside weep, so the
/// first start contacts nobody.
macro_rules! builtin {
    ($($k:literal),* $(,)?) => { &[$(($k, include_bytes!(concat!("../assets/icons/", $k, ".png")) as &[u8])),*] };
}
const BUILTIN: &[(&str, &[u8])] = builtin!(
    "duckduckgo.com", "search.brave.com", "startpage.com", "mojeek.com", "qwant.com", "ecosia.org", "bing.com", "google.com",
    "github.com", "youtube.com", "en.wikipedia.org", "reddit.com", "wiki.gentoo.org", "crates.io", "wiki.archlinux.org",
    "news.ycombinator.com", "stackoverflow.com", "mail.proton.me", "twitch.tv", "x.com", "discord.com", "open.spotify.com",
    "netflix.com", "amazon.com",
);

thread_local! {
    static SLOTS: RefCell<HashMap<String, Slot>> = RefCell::new(HashMap::new());
}

static DONE: Mutex<Vec<(String, Option<image::RgbaImage>)>> = Mutex::new(Vec::new());

pub fn dir() -> PathBuf {
    let base = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".cache"));
    let d = base.join("weep/icons");
    let _ = std::fs::create_dir_all(&d);
    d
}

/// "https://www.github.com/x" → ("github.com", "www.github.com")
fn hosts(url: &str) -> (String, String) {
    let rest = url.split_once("://").map(|x| x.1).unwrap_or(url);
    let real = rest.split(['/', '?', '#']).next().unwrap_or("").split('@').next_back().unwrap_or("").to_ascii_lowercase();
    let real = real.split(':').next().unwrap_or("").to_string();
    (real.trim_start_matches("www.").to_string(), real)
}

fn safe(key: &str) -> bool {
    !key.is_empty() && key.len() < 200 && key.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')
}

/// The icon for a site, if there is one yet. `fetch`: ask the site for it
/// (tiles, engines); otherwise only use what's cached or what Chromium gave us.
pub fn get(ctx: &egui::Context, url: &str, fetch: bool) -> Option<egui::TextureHandle> {
    let (key, real) = hosts(url);
    if !safe(&key) {
        return None;
    }
    SLOTS.with(|s| {
        let mut s = s.borrow_mut();
        match s.get(&key) {
            Some(Slot::Ready(t, _)) => return Some(t.clone()),
            Some(Slot::Pending) => return None,
            Some(Slot::Missing) if !fetch => return None,
            _ => {}
        }
        if let Some(img) = BUILTIN.iter().find(|b| b.0 == key).and_then(|b| image::load_from_memory(b.1).ok()) {
            let img = img.to_rgba8();
            let t = texture(ctx, &key, &img);
            s.insert(key, Slot::Ready(t.clone(), img.width()));
            return Some(t);
        }
        let file = dir().join(format!("{key}.png"));
        if let Ok(img) = image::open(&file) {
            let img = img.to_rgba8();
            let t = texture(ctx, &key, &img);
            s.insert(key, Slot::Ready(t.clone(), img.width()));
            return Some(t);
        }
        if !fetch {
            s.insert(key, Slot::Missing);
            return None;
        }
        // tried lately and the site had nothing usable
        let none = dir().join(format!("{key}.none"));
        let recent = std::fs::metadata(&none).and_then(|m| m.modified()).ok().and_then(|m| SystemTime::now().duration_since(m).ok()).is_some_and(|d| d < Duration::from_secs(7 * 86400));
        if recent {
            s.insert(key, Slot::Missing);
            return None;
        }
        s.insert(key.clone(), Slot::Pending);
        // one short-lived thread per site: a slow site doesn't hold up the others
        std::thread::spawn(move || {
            let img = fetch_icon(&real);
            match &img {
                Some(i) => {
                    let _ = i.save(dir().join(format!("{key}.png")));
                }
                None => {
                    let _ = std::fs::write(dir().join(format!("{key}.none")), b"");
                }
            }
            DONE.lock().unwrap().push((key, img));
            if let Some(c) = crate::engine::CTX.get() {
                c.request_repaint();
            }
        });
        None
    })
}

/// Chromium downloaded a page's favicon: use it (and keep it, if it's sharper
/// than what we had).
pub fn put(ctx: &egui::Context, url: &str, img: image::RgbaImage) {
    let (key, _) = hosts(url);
    if !safe(&key) || img.width() < 16 {
        return;
    }
    let img = shrink(img);
    SLOTS.with(|s| {
        let mut s = s.borrow_mut();
        if let Some(Slot::Ready(_, w)) = s.get(&key) {
            if *w >= img.width() {
                return;
            }
        }
        let _ = img.save(dir().join(format!("{key}.png")));
        let t = texture(ctx, &key, &img);
        s.insert(key, Slot::Ready(t, img.width()));
    });
}

/// Forget every saved icon (part of "delete browsing data": the cache says
/// which sites you've been to).
pub fn clear_cache() {
    let _ = std::fs::remove_dir_all(dir());
    SLOTS.with(|s| s.borrow_mut().clear());
}

/// Move icons the worker finished into textures (once per frame).
pub fn poll(ctx: &egui::Context) {
    let done: Vec<_> = std::mem::take(&mut *DONE.lock().unwrap());
    if done.is_empty() {
        return;
    }
    SLOTS.with(|s| {
        let mut s = s.borrow_mut();
        for (key, img) in done {
            match img {
                Some(i) => {
                    let t = texture(ctx, &key, &i);
                    s.insert(key, Slot::Ready(t, i.width()));
                }
                None => {
                    s.insert(key, Slot::Missing);
                }
            }
        }
    });
}

fn texture(ctx: &egui::Context, key: &str, img: &image::RgbaImage) -> egui::TextureHandle {
    let ci = egui::ColorImage::from_rgba_unmultiplied([img.width() as usize, img.height() as usize], img.as_raw());
    ctx.load_texture(format!("icon:{key}"), ci, egui::TextureOptions::LINEAR)
}

fn shrink(img: image::RgbaImage) -> image::RgbaImage {
    if img.width() > SIZE || img.height() > SIZE {
        image::imageops::resize(&img, SIZE, SIZE, image::imageops::FilterType::Lanczos3)
    } else {
        img
    }
}

// ───────────── fetching (worker thread) ─────────────

fn curl(url: &str, max: &str) -> Option<Vec<u8>> {
    let out = std::process::Command::new("curl")
        .args(["-fsSL", "--proto", "=https", "--max-time", "8", "--max-filesize", max, "-A", "Mozilla/5.0 (X11; Linux x86_64)", "-H", "Accept-Language: en-US,en", url])
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    (out.status.success() && !out.stdout.is_empty()).then_some(out.stdout)
}

fn decode(bytes: &[u8]) -> Option<image::RgbaImage> {
    let img = image::load_from_memory(bytes).ok()?.to_rgba8();
    (img.width() >= 16 && img.height() >= 16).then(|| shrink(img))
}

fn fetch_icon(host: &str) -> Option<image::RgbaImage> {
    let base = format!("https://{host}");
    let mut cands: Vec<(u32, String)> = curl(&format!("{base}/"), "2M").map(|html| link_icons(&String::from_utf8_lossy(&html), &base)).unwrap_or_default();
    cands.sort_by(|a, b| b.0.cmp(&a.0));
    let (big, small): (Vec<_>, Vec<_>) = cands.into_iter().partition(|c| c.0 >= 32);
    let mut order: Vec<String> = big.into_iter().map(|c| c.1).collect();
    order.push(format!("{base}/apple-touch-icon.png"));
    order.push(format!("{base}/favicon.ico"));
    order.push(format!("{base}/assets/favicon.ico"));
    order.extend(small.into_iter().map(|c| c.1));
    order.dedup();
    let mut best: Option<image::RgbaImage> = None;
    for u in order.iter().take(7) {
        let Some(img) = curl(u, "1M").and_then(|b| decode(&b)) else { continue };
        if img.width() >= 32 {
            return Some(img);
        }
        if best.as_ref().is_none_or(|b| b.width() < img.width()) {
            best = Some(img);
        }
    }
    best
}

/// `<link rel="icon" href=… sizes=…>` tags in a page → (size, absolute URL).
pub fn link_icons(html: &str, base: &str) -> Vec<(u32, String)> {
    let lower = html.to_ascii_lowercase();
    let mut out = vec![];
    let mut i = 0;
    while let Some(at) = lower[i..].find("<link") {
        let start = i + at;
        let end = lower[start..].find('>').map(|e| start + e).unwrap_or(lower.len());
        let tag = &html[start..end];
        let ltag = &lower[start..end];
        i = end;
        let rel = attr(tag, ltag, "rel").to_ascii_lowercase();
        if !rel.split_whitespace().any(|r| r == "icon" || r == "apple-touch-icon" || r == "apple-touch-icon-precomposed") {
            continue;
        }
        let href = attr(tag, ltag, "href").replace("&amp;", "&");
        if href.is_empty() || href.starts_with("data:") || href.to_ascii_lowercase().split('?').next().unwrap_or("").ends_with(".svg") || attr(tag, ltag, "type").contains("svg") {
            continue;
        }
        let sizes = attr(tag, ltag, "sizes");
        let size = sizes.split_whitespace().filter_map(|s| s.split(['x', 'X']).next()?.parse::<u32>().ok()).max().unwrap_or(if rel.contains("apple") { 180 } else { 16 });
        let abs = if href.starts_with("https://") {
            href
        } else if href.starts_with("http://") {
            continue;
        } else if let Some(r) = href.strip_prefix("//") {
            format!("https://{r}")
        } else if href.starts_with('/') {
            format!("{base}{href}")
        } else {
            format!("{base}/{href}")
        };
        out.push((size, abs));
    }
    out
}

fn attr(tag: &str, ltag: &str, name: &str) -> String {
    let mut from = 0;
    while let Some(p) = ltag[from..].find(name) {
        let p = from + p;
        from = p + name.len();
        // must be a whole attribute name followed by =
        let before_ok = p > 0 && ltag.as_bytes()[p - 1].is_ascii_whitespace();
        let rest = ltag[p + name.len()..].trim_start();
        if !before_ok || !rest.starts_with('=') {
            continue;
        }
        let vstart = tag.len() - rest.len() + 1;
        let v = tag[vstart..].trim_start();
        return match v.chars().next() {
            Some(q @ ('"' | '\'')) => v[1..].split(q).next().unwrap_or("").to_string(),
            _ => v.split(char::is_whitespace).next().unwrap_or("").trim_end_matches('/').to_string(),
        };
    }
    String::new()
}

/// Turn a CEF image into RGBA (for tab favicons).
pub fn from_cef(img: &cef::Image) -> Option<image::RgbaImage> {
    use cef::ImplImage;
    use cef::ImplBinaryValue;
    let (mut w, mut h) = (0, 0);
    let scale = if img.has_representation(2.0) == 1 { 2.0 } else { 1.0 };
    let bin = img.as_bitmap(scale, cef::ColorType::RGBA_8888, cef::AlphaType::POSTMULTIPLIED, Some(&mut w), Some(&mut h))?;
    let n = bin.size();
    if w <= 0 || h <= 0 || n != (w * h * 4) as usize {
        return None;
    }
    let mut buf = vec![0u8; n];
    bin.data(Some(&mut buf), 0);
    image::RgbaImage::from_raw(w as u32, h as u32, buf)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn links() {
        let html = r#"<head><link rel="icon" href="/fav.png" sizes="32x32"><link href='//cdn.x/a.png' rel='apple-touch-icon'><LINK REL=icon HREF=/i.svg><link rel="stylesheet" href="/s.css"></head>"#;
        let v = link_icons(html, "https://x.org");
        assert_eq!(v, vec![(32, "https://x.org/fav.png".to_string()), (180, "https://cdn.x/a.png".to_string())]);
        assert_eq!(hosts("https://www.GitHub.com:443/a"), ("github.com".into(), "www.github.com".into()));
    }
}
