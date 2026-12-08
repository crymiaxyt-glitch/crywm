//! PATH made easy: `path` lists it, `path add` / `path rm` change it and remember
//! the change in ~/.config/sob/path, and the usual personal bin folders
//! (~/.local/bin, ~/.cargo/bin, ~/bin, ~/go/bin) are always there if they exist.
use std::path::{Path, PathBuf};

pub fn file() -> PathBuf {
    std::env::var("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from(crate::expand::home()).join(".config"))
        .join("sob/path")
}

const PERSONAL: &[&str] = &[".local/bin", ".cargo/bin", "bin", "go/bin"];

/// Saved folders, in order (first = searched first).
pub fn saved() -> Vec<String> {
    std::fs::read_to_string(file()).unwrap_or_default().lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')).map(String::from).collect()
}

pub fn save(list: &[String]) -> std::io::Result<()> {
    let f = file();
    if let Some(d) = f.parent() {
        std::fs::create_dir_all(d)?;
    }
    let mut s = String::from("# folders sob adds to PATH (first = searched first). edit with `path add` / `path rm`\n");
    for l in list {
        s.push_str(l);
        s.push('\n');
    }
    std::fs::write(f, s)
}

/// `front` first, then `cur`, without duplicates (first one wins).
pub fn merge(front: &[String], cur: &str) -> String {
    let mut out: Vec<&str> = vec![];
    for p in front.iter().map(String::as_str).chain(cur.split(':')) {
        if !p.is_empty() && !out.contains(&p) {
            out.push(p);
        }
    }
    out.join(":")
}

/// PATH at startup: saved folders, then personal bins that exist, then the rest.
pub fn startup(cur: &str, home: &str) -> String {
    let mut front = saved();
    for p in PERSONAL {
        let full = format!("{home}/{p}");
        if Path::new(&full).is_dir() {
            front.push(full);
        }
    }
    merge(&front, cur)
}

/// "~/x" and relative folders → absolute, no trailing slash.
pub fn absolute(dir: &str, pwd: &str, home: &str) -> String {
    let p = if dir == "~" {
        home.to_string()
    } else if let Some(r) = dir.strip_prefix("~/") {
        format!("{home}/{r}")
    } else if dir.starts_with('/') {
        dir.to_string()
    } else {
        format!("{pwd}/{dir}")
    };
    let t = p.trim_end_matches('/');
    if t.is_empty() { "/".into() } else { t.into() }
}

/// Remove `what` (a folder or a 1-based number) from a PATH string.
pub fn remove(cur: &str, what: &str) -> (String, Option<String>) {
    let parts: Vec<&str> = cur.split(':').filter(|p| !p.is_empty()).collect();
    let idx = match what.parse::<usize>() {
        Ok(n) if n >= 1 && n <= parts.len() => Some(n - 1),
        _ => parts.iter().position(|p| p.trim_end_matches('/') == what.trim_end_matches('/')),
    };
    match idx {
        Some(i) => {
            let gone = parts[i].to_string();
            let rest: Vec<&str> = parts.iter().enumerate().filter(|(j, _)| *j != i).map(|(_, p)| *p).collect();
            (rest.join(":"), Some(gone))
        }
        None => (cur.to_string(), None),
    }
}

/// Drop duplicates and folders that don't exist.
pub fn fix(cur: &str) -> (String, Vec<String>) {
    let mut keep: Vec<&str> = vec![];
    let mut dropped = vec![];
    for p in cur.split(':').filter(|p| !p.is_empty()) {
        if keep.contains(&p) {
            dropped.push(format!("{p} (twice)"));
        } else if !Path::new(p).is_dir() {
            dropped.push(format!("{p} (doesn't exist)"));
        } else {
            keep.push(p);
        }
    }
    (keep.join(":"), dropped)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merging_and_removing() {
        assert_eq!(merge(&["/a".into(), "/b".into()], "/b:/c:/a:/d"), "/a:/b:/c:/d");
        assert_eq!(remove("/a:/b:/c", "2"), ("/a:/c".into(), Some("/b".into())));
        assert_eq!(remove("/a:/b:/c", "/c/"), ("/a:/b".into(), Some("/c".into())));
        assert_eq!(remove("/a", "/zz").1, None);
        assert_eq!(absolute("~/x/", "/p", "/h"), "/h/x");
        assert_eq!(absolute("bin", "/p", "/h"), "/p/bin");
        let (p, dropped) = fix("/usr:/usr:/definitely/not/here");
        assert_eq!(p, "/usr");
        assert_eq!(dropped.len(), 2);
    }
}
