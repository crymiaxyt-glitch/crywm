//! The freedesktop.org Trash (the one file managers share):
//! $XDG_DATA_HOME/Trash/files/<name> plus info/<name>.trashinfo.

use std::{
    io,
    path::{Path, PathBuf},
};

pub fn dir() -> PathBuf {
    std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).unwrap_or_else(|| crate::home().join(".local/share")).join("Trash")
}

/// A file in the trash.
#[derive(Clone, Debug)]
pub struct Trashed {
    /// where it lives now (Trash/files/...)
    pub path: PathBuf,
    /// where it came from
    pub original: PathBuf,
    /// "2026-12-08T13:45:02"
    pub deleted: String,
}

fn encode(p: &Path) -> String {
    let mut out = String::new();
    for b in p.to_string_lossy().bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'/' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn decode(s: &str) -> PathBuf {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    use std::os::unix::ffi::OsStringExt;
    PathBuf::from(std::ffi::OsString::from_vec(out))
}

fn now_stamp() -> String {
    std::process::Command::new("date")
        .arg("+%Y-%m-%dT%H:%M:%S")
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}

/// Copy a file or a whole folder (symlinks stay symlinks).
pub fn copy_all(from: &Path, to: &Path) -> io::Result<()> {
    let meta = std::fs::symlink_metadata(from)?;
    if meta.file_type().is_symlink() {
        std::os::unix::fs::symlink(std::fs::read_link(from)?, to)
    } else if meta.is_dir() {
        std::fs::create_dir(to)?;
        for e in std::fs::read_dir(from)? {
            let e = e?;
            copy_all(&e.path(), &to.join(e.file_name()))?;
        }
        std::fs::set_permissions(to, meta.permissions())
    } else {
        std::fs::copy(from, to).map(|_| ())
    }
}

/// Move without losing anything: rename, or copy + delete across disks.
pub fn move_path(from: &Path, to: &Path) -> io::Result<()> {
    match std::fs::rename(from, to) {
        Ok(()) => Ok(()),
        Err(e) if e.raw_os_error() == Some(18) => {
            // EXDEV: another filesystem
            copy_all(from, to)?;
            if std::fs::symlink_metadata(from)?.is_dir() {
                std::fs::remove_dir_all(from)
            } else {
                std::fs::remove_file(from)
            }
        }
        Err(e) => Err(e),
    }
}

/// Move `path` to the trash. Returns where it went.
pub fn put(path: &Path) -> io::Result<Trashed> {
    let original = std::path::absolute(path)?;
    let root = dir();
    std::fs::create_dir_all(root.join("files"))?;
    std::fs::create_dir_all(root.join("info"))?;
    let name = original.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "file".into());
    let (stem, ext) = match name.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() => (s.to_string(), format!(".{e}")),
        _ => (name.clone(), String::new()),
    };
    let deleted = now_stamp();
    // claim a unique info file first (O_EXCL), as the spec asks
    let mut n = 1;
    let (info, target) = loop {
        let cand = if n == 1 { name.clone() } else { format!("{stem}.{n}{ext}") };
        let info = root.join("info").join(format!("{cand}.trashinfo"));
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&info) {
            Ok(mut f) => {
                use std::io::Write;
                write!(f, "[Trash Info]\nPath={}\nDeletionDate={deleted}\n", encode(&original))?;
                break (info, root.join("files").join(cand));
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => n += 1,
            Err(e) => return Err(e),
        }
    };
    if let Err(e) = move_path(&original, &target) {
        let _ = std::fs::remove_file(&info);
        return Err(e);
    }
    Ok(Trashed { path: target, original, deleted })
}

/// Everything in the trash, newest first.
pub fn list() -> Vec<Trashed> {
    let root = dir();
    let mut out = vec![];
    let Ok(rd) = std::fs::read_dir(root.join("info")) else { return out };
    for e in rd.flatten() {
        let p = e.path();
        let Some(name) = p.file_name().and_then(|n| n.to_str()).and_then(|n| n.strip_suffix(".trashinfo")) else { continue };
        let text = std::fs::read_to_string(&p).unwrap_or_default();
        let field = |k: &str| text.lines().find_map(|l| l.strip_prefix(k)).unwrap_or("").to_string();
        let path = root.join("files").join(name);
        if std::fs::symlink_metadata(&path).is_err() {
            continue;
        }
        out.push(Trashed { path, original: decode(&field("Path=")), deleted: field("DeletionDate=") });
    }
    out.sort_by(|a, b| b.deleted.cmp(&a.deleted));
    out
}

fn info_of(t: &Path) -> PathBuf {
    dir().join("info").join(format!("{}.trashinfo", t.file_name().unwrap_or_default().to_string_lossy()))
}

/// Put it back where it came from (fails if something is there now).
pub fn restore(t: &Trashed) -> io::Result<PathBuf> {
    if std::fs::symlink_metadata(&t.original).is_ok() {
        return Err(io::Error::new(io::ErrorKind::AlreadyExists, format!("{} already exists", t.original.display())));
    }
    if let Some(parent) = t.original.parent() {
        std::fs::create_dir_all(parent)?;
    }
    move_path(&t.path, &t.original)?;
    let _ = std::fs::remove_file(info_of(&t.path));
    Ok(t.original.clone())
}

/// Delete one trashed item for good.
pub fn erase(t: &Path) -> io::Result<()> {
    let r = if std::fs::symlink_metadata(t)?.is_dir() { std::fs::remove_dir_all(t) } else { std::fs::remove_file(t) };
    let _ = std::fs::remove_file(info_of(t));
    r
}

pub fn empty() -> io::Result<()> {
    for t in list() {
        erase(&t.path)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn roundtrip() {
        let base = std::env::temp_dir().join(format!("cry-trash-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join("data")).unwrap();
        std::env::set_var("XDG_DATA_HOME", base.join("data"));
        let f = base.join("my file %.txt");
        std::fs::write(&f, "hi").unwrap();
        let t = put(&f).unwrap();
        assert!(!f.exists());
        let f2 = base.join("my file %.txt");
        std::fs::write(&f2, "again").unwrap();
        let t2 = put(&f2).unwrap();
        assert_ne!(t.path, t2.path);
        let l = list();
        assert_eq!(l.len(), 2);
        assert!(l.iter().all(|x| x.original == f));
        restore(&t).unwrap();
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "hi");
        assert!(restore(&t2).is_err()); // the name is taken again
        empty().unwrap();
        assert!(list().is_empty());
        let _ = std::fs::remove_dir_all(&base);
    }
}
