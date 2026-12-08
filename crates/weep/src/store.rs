//! History and bookmarks: plain JSON files in weep's data folder, never synced
//! anywhere. History can be turned off (settings) and private tabs never add to it.

use serde::{Deserialize, Serialize};

#[derive(Clone, Serialize, Deserialize)]
pub struct Visit {
    pub url: String,
    pub title: String,
    pub visits: u32,
    /// unix seconds
    pub last: u64,
}

#[derive(Clone, Serialize, Deserialize, PartialEq)]
pub struct Bookmark {
    pub title: String,
    pub url: String,
}

#[derive(Default)]
pub struct Store {
    pub history: Vec<Visit>,
    pub bookmarks: Vec<Bookmark>,
    dirty_h: bool,
    dirty_b: bool,
}

const MAX_HISTORY: usize = 3000;

pub fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn read<T: for<'a> Deserialize<'a>>(name: &str) -> Vec<T> {
    std::fs::read_to_string(crate::data_dir().join(name)).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

fn write<T: Serialize>(name: &str, v: &T) {
    let p = crate::data_dir().join(name);
    let tmp = p.with_extension("tmp");
    if let Ok(j) = serde_json::to_string(v) {
        if std::fs::write(&tmp, j).is_ok() {
            let _ = std::fs::rename(&tmp, &p);
        }
    }
}

/// URLs not worth remembering.
fn skip(url: &str) -> bool {
    !(url.starts_with("https://") || url.starts_with("http://")) || url.len() > 2048
}

impl Store {
    pub fn load() -> Store {
        Store { history: read("history.json"), bookmarks: read("bookmarks.json"), ..Default::default() }
    }

    pub fn visit(&mut self, url: &str, title: &str) {
        if skip(url) {
            return;
        }
        let t = now();
        if let Some(i) = self.history.iter().position(|v| v.url == url) {
            let mut v = self.history.remove(i);
            // a title update for the same page load isn't another visit
            if t.saturating_sub(v.last) > 30 || title.is_empty() {
                v.visits += 1;
            }
            if !title.is_empty() {
                v.title = title.to_string();
            }
            v.last = t;
            self.history.insert(0, v);
        } else {
            self.history.insert(0, Visit { url: url.into(), title: title.into(), visits: 1, last: t });
            self.history.truncate(MAX_HISTORY);
        }
        self.dirty_h = true;
    }

    pub fn clear_history(&mut self) {
        self.history.clear();
        self.dirty_h = true;
        self.save();
    }

    pub fn forget(&mut self, url: &str) {
        self.history.retain(|v| v.url != url);
        self.dirty_h = true;
    }

    pub fn is_bookmarked(&self, url: &str) -> bool {
        self.bookmarks.iter().any(|b| b.url == url)
    }

    /// Returns true if it's bookmarked now.
    pub fn toggle_bookmark(&mut self, url: &str, title: &str) -> bool {
        self.dirty_b = true;
        if let Some(i) = self.bookmarks.iter().position(|b| b.url == url) {
            self.bookmarks.remove(i);
            false
        } else {
            self.bookmarks.insert(0, Bookmark { title: if title.is_empty() { url.into() } else { title.into() }, url: url.into() });
            true
        }
    }

    pub fn remove_bookmark(&mut self, url: &str) {
        self.bookmarks.retain(|b| b.url != url);
        self.dirty_b = true;
    }

    pub fn save(&mut self) {
        if self.dirty_h {
            write("history.json", &self.history);
            self.dirty_h = false;
        }
        if self.dirty_b {
            write("bookmarks.json", &self.bookmarks);
            self.dirty_b = false;
        }
    }

    /// Address-bar suggestions: bookmarks first, then history by how often
    /// and how recently you went there.
    pub fn suggest(&self, q: &str, n: usize) -> Vec<(String, String, bool)> {
        let q = q.trim().to_lowercase();
        if q.is_empty() {
            return vec![];
        }
        let words: Vec<&str> = q.split_whitespace().collect();
        let hit = |url: &str, title: &str| {
            let u = url.to_lowercase();
            let t = title.to_lowercase();
            words.iter().all(|w| u.contains(w) || t.contains(w))
        };
        let bare = |u: &str| u.trim_start_matches("https://").trim_start_matches("http://").trim_start_matches("www.").to_lowercase();
        let mut out: Vec<(i64, String, String, bool)> = vec![];
        for b in &self.bookmarks {
            if hit(&b.url, &b.title) {
                let pre = bare(&b.url).starts_with(&q) as i64;
                out.push((1_000_000 + pre * 500_000, b.url.clone(), b.title.clone(), true));
            }
        }
        let t = now();
        for v in &self.history {
            if out.iter().any(|o| o.1 == v.url) || !hit(&v.url, &v.title) {
                continue;
            }
            let age_days = (t.saturating_sub(v.last) / 86400) as i64;
            let pre = bare(&v.url).starts_with(&q) as i64;
            out.push((v.visits as i64 * 100 - age_days * 3 + pre * 5_000, v.url.clone(), v.title.clone(), false));
        }
        out.sort_by(|a, b| b.0.cmp(&a.0));
        out.into_iter().take(n).map(|o| (o.1, o.2, o.3)).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn suggest() {
        let mut s = Store::default();
        s.visit("https://github.com/rust-lang/rust", "rust-lang/rust");
        s.visit("https://docs.rs/egui", "egui docs");
        s.visit("about:blank", "");
        assert_eq!(s.history.len(), 2);
        s.toggle_bookmark("https://doc.rust-lang.org", "Rust docs");
        let v = s.suggest("rust", 5);
        assert_eq!(v[0].0, "https://doc.rust-lang.org");
        assert!(v.iter().any(|x| x.0.contains("github")));
        assert!(s.suggest("egui docs", 5)[0].0.contains("docs.rs"));
    }
}
