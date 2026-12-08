//! Listing folders, file kinds and the background worker for file operations.

use std::{
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::Sender,
        Arc,
    },
    time::SystemTime,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Folder,
    Image,
    Video,
    Audio,
    Text,
    Code,
    Archive,
    Pdf,
    Doc,
    Exec,
    Other,
}

impl Kind {
    pub fn of(name: &str, is_dir: bool, exec: bool) -> Kind {
        if is_dir {
            return Kind::Folder;
        }
        let ext = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
        match ext.as_str() {
            "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp" | "ico" | "svg" | "avif" | "heic" | "tiff" | "tif" | "jfif" => Kind::Image,
            "mp4" | "mkv" | "webm" | "mov" | "avi" | "m4v" | "flv" | "wmv" => Kind::Video,
            "mp3" | "flac" | "ogg" | "opus" | "wav" | "m4a" | "aac" => Kind::Audio,
            "txt" | "md" | "log" | "csv" | "ini" | "conf" | "cfg" | "nfo" => Kind::Text,
            "rs" | "py" | "c" | "h" | "cpp" | "hpp" | "js" | "ts" | "tsx" | "jsx" | "go" | "java" | "kt" | "sh" | "zsh" | "lua" | "rb" | "html" | "css" | "json" | "toml" | "yaml" | "yml" | "xml" | "sql" | "nix" | "zig" => Kind::Code,
            "zip" | "tar" | "gz" | "tgz" | "xz" | "txz" | "bz2" | "zst" | "7z" | "rar" => Kind::Archive,
            "pdf" => Kind::Pdf,
            "doc" | "docx" | "odt" | "xls" | "xlsx" | "ods" | "ppt" | "pptx" | "odp" | "epub" => Kind::Doc,
            _ if exec => Kind::Exec,
            "" if name == "Makefile" || name == "Dockerfile" => Kind::Code,
            _ => Kind::Other,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Kind::Folder => "Folder",
            Kind::Image => "Image",
            Kind::Video => "Video",
            Kind::Audio => "Audio",
            Kind::Text => "Text",
            Kind::Code => "Code",
            Kind::Archive => "Archive",
            Kind::Pdf => "PDF",
            Kind::Doc => "Document",
            Kind::Exec => "Program",
            Kind::Other => "File",
        }
    }
    /// rgb of the label band on the file icon
    pub fn color(self) -> [u8; 3] {
        match self {
            Kind::Folder => [120, 160, 255],
            Kind::Image => [64, 200, 140],
            Kind::Video => [255, 110, 90],
            Kind::Audio => [255, 170, 60],
            Kind::Text => [170, 170, 185],
            Kind::Code => [120, 170, 255],
            Kind::Archive => [210, 160, 90],
            Kind::Pdf => [235, 70, 70],
            Kind::Doc => [70, 140, 235],
            Kind::Exec => [190, 120, 255],
            Kind::Other => [140, 140, 150],
        }
    }
}

/// A guess good enough to find "open with" apps.
pub fn mime_of(path: &Path, is_dir: bool) -> String {
    if is_dir {
        return "inode/directory".into();
    }
    let ext = path.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase()).unwrap_or_default();
    let m = match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" | "jfif" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "bmp" => "image/bmp",
        "svg" => "image/svg+xml",
        "ico" => "image/vnd.microsoft.icon",
        "avif" => "image/avif",
        "tif" | "tiff" => "image/tiff",
        "mp4" | "m4v" => "video/mp4",
        "mkv" => "video/x-matroska",
        "webm" => "video/webm",
        "mov" => "video/quicktime",
        "avi" => "video/x-msvideo",
        "mp3" => "audio/mpeg",
        "flac" => "audio/flac",
        "ogg" | "opus" => "audio/ogg",
        "wav" => "audio/x-wav",
        "m4a" => "audio/mp4",
        "pdf" => "application/pdf",
        "zip" => "application/zip",
        "tar" => "application/x-tar",
        "gz" | "tgz" => "application/gzip",
        "xz" | "txz" => "application/x-xz",
        "zst" => "application/zstd",
        "7z" => "application/x-7z-compressed",
        "rar" => "application/vnd.rar",
        "html" | "htm" => "text/html",
        "md" => "text/markdown",
        "json" => "application/json",
        "epub" => "application/epub+zip",
        "odt" => "application/vnd.oasis.opendocument.text",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "rs" => "text/rust",
        "py" => "text/x-python",
        "sh" => "application/x-shellscript",
        "c" | "h" => "text/x-c",
        _ => "text/plain",
    };
    m.into()
}

#[derive(Clone, Debug)]
pub struct Entry {
    pub path: PathBuf,
    pub name: String,
    pub is_dir: bool,
    pub is_link: bool,
    pub size: u64,
    pub modified: SystemTime,
    pub kind: Kind,
    pub hidden: bool,
    pub mode: u32,
    /// for items in the trash: where it came from
    pub origin: Option<PathBuf>,
}

pub fn entry(path: PathBuf) -> Option<Entry> {
    use std::os::unix::fs::PermissionsExt;
    let lmeta = std::fs::symlink_metadata(&path).ok()?;
    let is_link = lmeta.file_type().is_symlink();
    let meta = if is_link { std::fs::metadata(&path).unwrap_or(lmeta) } else { lmeta };
    let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| path.to_string_lossy().to_string());
    let mode = meta.permissions().mode();
    let is_dir = meta.is_dir();
    Some(Entry {
        kind: Kind::of(&name, is_dir, mode & 0o111 != 0),
        hidden: name.starts_with('.'),
        size: if is_dir { 0 } else { meta.len() },
        modified: meta.modified().unwrap_or(SystemTime::UNIX_EPOCH),
        is_dir,
        is_link,
        mode,
        name,
        path,
        origin: None,
    })
}

pub fn list(dir: &Path) -> Result<Vec<Entry>, String> {
    let rd = std::fs::read_dir(dir).map_err(|e| e.to_string())?;
    Ok(rd.flatten().filter_map(|e| entry(e.path())).collect())
}

pub fn list_trash() -> Vec<Entry> {
    cry_common::trash::list()
        .into_iter()
        .filter_map(|t| {
            let mut e = entry(t.path.clone())?;
            e.name = t.original.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or(e.name);
            e.origin = Some(t.original);
            Some(e)
        })
        .collect()
}

/// Recursive search below `dir` (names containing `q`), capped.
pub fn search(dir: &Path, q: &str, cancel: &AtomicBool, max: usize) -> Vec<Entry> {
    let q = q.to_lowercase();
    let mut out = vec![];
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        if cancel.load(Ordering::Relaxed) || out.len() >= max {
            break;
        }
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            let Ok(ft) = e.file_type() else { continue };
            if ft.is_dir() && !name.starts_with('.') {
                stack.push(e.path());
            }
            if name.to_lowercase().contains(&q) {
                if let Some(en) = entry(e.path()) {
                    out.push(en);
                }
            }
        }
    }
    out
}

/// Total size and file count of a folder (for Properties).
pub fn du(p: &Path) -> (u64, u64) {
    let mut size = 0;
    let mut files = 0;
    let mut stack = vec![p.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            let Ok(m) = e.metadata() else { continue };
            if e.file_type().map(|t| t.is_symlink()).unwrap_or(false) {
                continue;
            }
            if m.is_dir() {
                stack.push(e.path());
            } else {
                size += m.len();
                files += 1;
            }
        }
    }
    (size, files)
}

pub fn free_space(p: &Path) -> Option<(u64, u64)> {
    let o = std::process::Command::new("df").args(["-B1", "--output=avail,size"]).arg(p).output().ok()?;
    let s = String::from_utf8(o.stdout).ok()?;
    let mut it = s.lines().nth(1)?.split_whitespace();
    Some((it.next()?.parse().ok()?, it.next()?.parse().ok()?))
}

pub fn human(b: u64) -> String {
    let u = ["B", "KB", "MB", "GB", "TB"];
    let mut v = b as f64;
    let mut i = 0;
    while v >= 1024.0 && i < 4 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 {
        format!("{b} B")
    } else if v < 10.0 {
        format!("{v:.1} {}", u[i])
    } else {
        format!("{v:.0} {}", u[i])
    }
}

pub fn perms(mode: u32, dir: bool) -> String {
    let mut s = String::from(if dir { "d" } else { "-" });
    for shift in [6, 3, 0] {
        let b = (mode >> shift) & 7;
        s.push(if b & 4 != 0 { 'r' } else { '-' });
        s.push(if b & 2 != 0 { 'w' } else { '-' });
        s.push(if b & 1 != 0 { 'x' } else { '-' });
    }
    s
}

/// "photo.png" → "photo (2).png" until free.
pub fn free_name(dir: &Path, name: &str) -> PathBuf {
    let p = dir.join(name);
    if std::fs::symlink_metadata(&p).is_err() {
        return p;
    }
    let (stem, ext) = match name.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() => (s.to_string(), format!(".{e}")),
        _ => (name.to_string(), String::new()),
    };
    for n in 2.. {
        let p = dir.join(format!("{stem} ({n}){ext}"));
        if std::fs::symlink_metadata(&p).is_err() {
            return p;
        }
    }
    unreachable!()
}

// ───────────── background operations ─────────────

#[derive(Clone, Debug)]
pub enum Op {
    Copy(Vec<PathBuf>, PathBuf),
    Move(Vec<PathBuf>, PathBuf),
    Trash(Vec<PathBuf>),
    Delete(Vec<PathBuf>),
    Restore(Vec<PathBuf>),
    EmptyTrash,
    Extract(PathBuf),
    Compress(Vec<PathBuf>, PathBuf),
}

impl Op {
    pub fn verb(&self) -> &'static str {
        match self {
            Op::Copy(..) => "Copying",
            Op::Move(..) => "Moving",
            Op::Trash(..) => "Moving to the trash",
            Op::Delete(..) => "Deleting",
            Op::Restore(..) => "Restoring",
            Op::EmptyTrash => "Emptying the trash",
            Op::Extract(..) => "Extracting",
            Op::Compress(..) => "Compressing",
        }
    }
}

pub struct Progress {
    pub done: AtomicU64,
    pub total: AtomicU64,
}

pub enum Done {
    Ok { msg: String, undo: Option<Vec<cry_common::trash::Trashed>> },
    Err(String),
}

fn count(paths: &[PathBuf]) -> u64 {
    paths.iter().map(|p| if p.is_dir() { du(p).0 } else { std::fs::metadata(p).map(|m| m.len()).unwrap_or(0) }).sum::<u64>().max(1)
}

fn copy_tracked(from: &Path, to: &Path, prog: &Progress) -> std::io::Result<()> {
    let meta = std::fs::symlink_metadata(from)?;
    if meta.file_type().is_symlink() {
        std::os::unix::fs::symlink(std::fs::read_link(from)?, to)
    } else if meta.is_dir() {
        std::fs::create_dir(to)?;
        for e in std::fs::read_dir(from)? {
            let e = e?;
            copy_tracked(&e.path(), &to.join(e.file_name()), prog)?;
        }
        std::fs::set_permissions(to, meta.permissions())
    } else {
        std::fs::copy(from, to)?;
        prog.done.fetch_add(meta.len(), Ordering::Relaxed);
        Ok(())
    }
}

fn plural(n: usize, one: &str) -> String {
    if n == 1 { format!("1 {one}") } else { format!("{n} {one}s") }
}

pub fn run(op: Op, prog: Arc<Progress>, tx: Sender<Done>, wake: impl Fn() + Send + 'static) {
    std::thread::spawn(move || {
        let r: Result<Done, String> = (|| {
            match op {
                Op::Copy(src, dst) | Op::Move(src, dst) if src.iter().any(|s| dst.starts_with(s)) => {
                    Err("can't put a folder inside itself".to_string())
                }
                Op::Copy(src, dst) => {
                    prog.total.store(count(&src), Ordering::Relaxed);
                    for s in &src {
                        let name = s.file_name().unwrap_or_default().to_string_lossy().to_string();
                        let t = free_name(&dst, &name);
                        copy_tracked(s, &t, &prog).map_err(|e| format!("{name}: {e}"))?;
                    }
                    Ok(Done::Ok { msg: format!("Copied {}", plural(src.len(), "item")), undo: None })
                }
                Op::Move(src, dst) => {
                    prog.total.store(src.len() as u64, Ordering::Relaxed);
                    let mut moved = 0;
                    for s in &src {
                        if s.parent() == Some(dst.as_path()) {
                            continue;
                        }
                        let name = s.file_name().unwrap_or_default().to_string_lossy().to_string();
                        let t = free_name(&dst, &name);
                        cry_common::trash::move_path(s, &t).map_err(|e| format!("{name}: {e}"))?;
                        moved += 1;
                        prog.done.fetch_add(1, Ordering::Relaxed);
                    }
                    Ok(Done::Ok { msg: format!("Moved {}", plural(moved, "item")), undo: None })
                }
                Op::Trash(src) => {
                    prog.total.store(src.len() as u64, Ordering::Relaxed);
                    let mut undo = vec![];
                    for s in &src {
                        undo.push(cry_common::trash::put(s).map_err(|e| format!("{}: {e}", s.display()))?);
                        prog.done.fetch_add(1, Ordering::Relaxed);
                    }
                    Ok(Done::Ok { msg: format!("Moved {} to the trash", plural(src.len(), "item")), undo: Some(undo) })
                }
                Op::Delete(src) => {
                    for s in &src {
                        let r = if std::fs::symlink_metadata(s).map(|m| m.is_dir()).unwrap_or(false) { std::fs::remove_dir_all(s) } else { std::fs::remove_file(s) };
                        r.map_err(|e| format!("{}: {e}", s.display()))?;
                        // trashed items also lose their .trashinfo
                        if s.starts_with(cry_common::trash::dir()) {
                            let _ = cry_common::trash::erase(s);
                        }
                    }
                    Ok(Done::Ok { msg: format!("Deleted {}", plural(src.len(), "item")), undo: None })
                }
                Op::Restore(src) => {
                    let all = cry_common::trash::list();
                    for s in &src {
                        if let Some(t) = all.iter().find(|t| t.path == *s) {
                            cry_common::trash::restore(t).map_err(|e| e.to_string())?;
                        }
                    }
                    Ok(Done::Ok { msg: format!("Restored {}", plural(src.len(), "item")), undo: None })
                }
                Op::EmptyTrash => {
                    cry_common::trash::empty().map_err(|e| e.to_string())?;
                    Ok(Done::Ok { msg: "The trash is empty".into(), undo: None })
                }
                Op::Extract(file) => {
                    let dir = file.parent().unwrap_or(Path::new(".")).to_path_buf();
                    let name = file.file_name().unwrap_or_default().to_string_lossy().to_string();
                    let stem = ["tar.gz", "tar.xz", "tar.zst", "tar.bz2", "tgz", "txz", "zip", "tar", "7z", "rar"]
                        .iter()
                        .find_map(|e| name.strip_suffix(&format!(".{e}")))
                        .unwrap_or(&name)
                        .to_string();
                    let out = free_name(&dir, &stem);
                    std::fs::create_dir_all(&out).map_err(|e| e.to_string())?;
                    let lower = name.to_lowercase();
                    let status = if lower.ends_with(".zip") {
                        std::process::Command::new("unzip").arg("-q").arg(&file).arg("-d").arg(&out).status()
                    } else if lower.ends_with(".7z") {
                        std::process::Command::new("7z").arg("x").arg(format!("-o{}", out.display())).arg(&file).status()
                    } else {
                        std::process::Command::new("tar").arg("-xf").arg(&file).arg("-C").arg(&out).status()
                    };
                    match status {
                        Ok(s) if s.success() => Ok(Done::Ok { msg: format!("Extracted to {}", out.file_name().unwrap_or_default().to_string_lossy()), undo: None }),
                        Ok(_) => {
                            let _ = std::fs::remove_dir(&out);
                            Err(format!("couldn't extract {name}"))
                        }
                        Err(e) => {
                            let _ = std::fs::remove_dir(&out);
                            Err(format!("couldn't run the extractor: {e}"))
                        }
                    }
                }
                Op::Compress(src, out) => {
                    let dir = out.parent().unwrap_or(Path::new(".")).to_path_buf();
                    let names: Vec<String> = src.iter().filter_map(|s| s.file_name().map(|n| n.to_string_lossy().to_string())).collect();
                    let st = std::process::Command::new("tar").arg("-czf").arg(&out).arg("-C").arg(&dir).args(&names).status().map_err(|e| e.to_string())?;
                    if !st.success() {
                        return Err("tar failed".into());
                    }
                    Ok(Done::Ok { msg: format!("Made {}", out.file_name().unwrap_or_default().to_string_lossy()), undo: None })
                }
            }
        })();
        let _ = tx.send(r.unwrap_or_else(Done::Err));
        wake();
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn kinds_and_names() {
        assert_eq!(Kind::of("a.PNG", false, false), Kind::Image);
        assert_eq!(Kind::of("run", false, true), Kind::Exec);
        assert_eq!(Kind::of("x", true, false), Kind::Folder);
        assert_eq!(perms(0o755, true), "drwxr-xr-x");
        assert_eq!(human(1536), "1.5 KB");
        let d = std::env::temp_dir().join(format!("puddle-test-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("a.txt"), "x").unwrap();
        assert_eq!(free_name(&d, "a.txt"), d.join("a (2).txt"));
        assert_eq!(free_name(&d, "b.txt"), d.join("b.txt"));
        std::fs::remove_dir_all(&d).unwrap();
    }
}
