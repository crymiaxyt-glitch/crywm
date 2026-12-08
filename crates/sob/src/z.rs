//! Remembered directories for `z` (frecency jump).

use std::path::PathBuf;

#[derive(Default)]
pub struct Dirs {
    /// (path, visits, last visit unix secs)
    list: Vec<(String, f64, u64)>,
    file: Option<PathBuf>,
    dirty: bool,
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

impl Dirs {
    pub fn load(file: PathBuf) -> Dirs {
        let list = std::fs::read_to_string(&file)
            .unwrap_or_default()
            .lines()
            .filter_map(|l| {
                let mut it = l.splitn(3, '\t');
                Some((it.next()?.parse().ok()?, it.next()?.parse().ok()?, it.next()?.to_string()))
            })
            .map(|(c, t, p)| (p, c, t))
            .collect();
        Dirs { list, file: Some(file), dirty: false }
    }

    pub fn visit(&mut self, p: &str) {
        if p == crate::expand::home() || p == "/" {
            return;
        }
        let t = now();
        match self.list.iter_mut().find(|e| e.0 == p) {
            Some(e) => {
                e.1 += 1.0;
                e.2 = t;
            }
            None => self.list.push((p.to_string(), 1.0, t)),
        }
        if self.list.len() > 500 {
            self.list.sort_by(|a, b| b.1.total_cmp(&a.1));
            self.list.truncate(400);
        }
        self.dirty = true;
        self.save();
    }

    /// Matching directories, best first. Words must appear in order.
    pub fn ranked(&self, words: &[&str]) -> Vec<(f64, String)> {
        let t = now();
        let words: Vec<String> = words.iter().map(|w| w.to_lowercase()).collect();
        let mut v: Vec<(f64, String)> = self
            .list
            .iter()
            .filter(|(p, _, _)| {
                let lp = p.to_lowercase();
                let mut at = 0;
                words.iter().all(|w| match lp[at..].find(w.as_str()) {
                    Some(i) => {
                        at += i + w.len();
                        true
                    }
                    None => false,
                })
            })
            .filter(|(p, _, _)| std::path::Path::new(p).is_dir())
            .map(|(p, c, last)| {
                let age = t.saturating_sub(*last);
                let w = if age < 3600 { 4.0 } else if age < 86400 { 2.0 } else if age < 604800 { 0.5 } else { 0.25 };
                let tail = p.rsplit('/').next().unwrap_or("").to_lowercase();
                let bonus = if words.last().is_some_and(|l| tail.contains(l.as_str())) { 2.0 } else { 1.0 };
                (c * w * bonus, p.clone())
            })
            .collect();
        v.sort_by(|a, b| b.0.total_cmp(&a.0));
        v
    }

    pub fn save(&mut self) {
        let (Some(f), true) = (&self.file, self.dirty) else { return };
        if let Some(d) = f.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        let s: String = self.list.iter().map(|(p, c, t)| format!("{c}\t{t}\t{p}\n")).collect();
        let _ = std::fs::write(f, s);
        self.dirty = false;
    }
}
