//! Shared by crywm, crywm-setup and every cry-* app.

pub mod apps;
pub mod config;
pub mod cursors;
pub mod desktop;
pub mod fonts;
pub mod ipc;
pub mod store;
pub mod sys;
pub mod trash;
pub mod update;
pub mod walls;

/// Is `bin` on PATH?
pub fn which(bin: &str) -> bool {
    let bin = bin.split_whitespace().next().unwrap_or("");
    if bin.is_empty() {
        return false;
    }
    if bin.contains('/') {
        return std::path::Path::new(bin).is_file();
    }
    std::env::var_os("PATH").map(|p| std::env::split_paths(&p).any(|d| d.join(bin).is_file())).unwrap_or(false)
}

/// `~/...` → absolute
pub fn home() -> std::path::PathBuf {
    std::env::var_os("HOME").map(Into::into).unwrap_or_else(|| "/".into())
}

pub fn data_dir() -> std::path::PathBuf {
    std::env::var_os("XDG_DATA_HOME")
        .map(std::path::PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| home().join(".local/share"))
}

pub fn cache_dir() -> std::path::PathBuf {
    std::env::var_os("XDG_CACHE_HOME")
        .map(std::path::PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| home().join(".cache"))
        .join("crywm")
}
