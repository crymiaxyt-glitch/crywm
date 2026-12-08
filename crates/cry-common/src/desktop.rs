//! Desktop presets (picked in setup) and default apps (`mimeapps.list`).

use crate::config::Config;
use std::path::PathBuf;

/// (id, name, one-line description)
pub const PRESETS: &[(&str, &str, &str)] = &[
    ("de", "Full desktop", "Every cry app: bar with tray, dock, notifications, launcher, OSD, power menu, plus tearminal, puddle, bleary and weep as your apps"),
    ("hybrid", "Hybrid", "The cry bar, notifications, launcher and OSD, but no dock, and your own terminal and apps"),
    ("minimal", "Minimalist", "Just windows: no bar (so no tray or recording timer) and no dock. Popups for notifications, volume and the launcher stay"),
];

/// What a kind of file opens with.
pub struct Category {
    pub name: &'static str,
    pub mimes: &'static [&'static str],
}

pub const CATEGORIES: &[Category] = &[
    Category { name: "Web browser", mimes: &["x-scheme-handler/http", "x-scheme-handler/https", "text/html"] },
    Category { name: "Files", mimes: &["inode/directory"] },
    Category { name: "Images", mimes: &["image/png", "image/jpeg", "image/gif", "image/webp", "image/bmp", "image/svg+xml"] },
    Category { name: "Videos", mimes: &["video/mp4", "video/x-matroska", "video/webm", "video/quicktime"] },
    Category { name: "Music", mimes: &["audio/mpeg", "audio/flac", "audio/ogg", "audio/x-wav"] },
    Category { name: "Text", mimes: &["text/plain"] },
    Category { name: "PDF", mimes: &["application/pdf"] },
];

fn config_home() -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).unwrap_or_else(|| crate::home().join(".config"))
}

pub fn mimeapps_path() -> PathBuf {
    config_home().join("mimeapps.list")
}

/// Every applications/ folder, most important first.
pub fn app_dirs() -> Vec<PathBuf> {
    let data_home = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).unwrap_or_else(|| crate::home().join(".local/share"));
    let dirs = std::env::var("XDG_DATA_DIRS").unwrap_or_else(|_| "/usr/local/share:/usr/share".into());
    std::iter::once(data_home).chain(dirs.split(':').filter(|d| !d.is_empty()).map(PathBuf::from)).map(|d| d.join("applications")).collect()
}

/// Is `<id>` (e.g. "puddle.desktop") installed?
pub fn has_app(id: &str) -> bool {
    app_dirs().iter().any(|d| d.join(id).is_file())
}

/// The `[Default Applications]` entry for a mime type.
pub fn default_for(mime: &str) -> Option<String> {
    let text = std::fs::read_to_string(mimeapps_path()).ok()?;
    get_default(&text, mime)
}

pub fn get_default(text: &str, mime: &str) -> Option<String> {
    let mut inside = false;
    for line in text.lines() {
        let l = line.trim();
        if l.starts_with('[') {
            inside = l == "[Default Applications]";
        } else if inside {
            if let Some((k, v)) = l.split_once('=') {
                if k.trim() == mime {
                    return v.split(';').map(str::trim).find(|s| !s.is_empty()).map(String::from);
                }
            }
        }
    }
    None
}

/// Set `mime = app` lines in `[Default Applications]`, keeping everything else.
pub fn set_defaults_in(text: &str, pairs: &[(&str, &str)]) -> String {
    let mut lines: Vec<String> = text.lines().map(String::from).collect();
    let start = lines.iter().position(|l| l.trim() == "[Default Applications]");
    let start = match start {
        Some(i) => i,
        None => {
            if lines.last().is_some_and(|l| !l.trim().is_empty()) {
                lines.push(String::new());
            }
            lines.push("[Default Applications]".into());
            lines.len() - 1
        }
    };
    let mut end = lines[start + 1..].iter().position(|l| l.trim().starts_with('[')).map(|i| start + 1 + i).unwrap_or(lines.len());
    for (mime, app) in pairs {
        let at = lines[start + 1..end].iter().position(|l| l.split_once('=').is_some_and(|(k, _)| k.trim() == *mime));
        let line = format!("{mime}={app};");
        match at {
            Some(i) => lines[start + 1 + i] = line,
            None => {
                // after the last non-blank line of the section
                let mut ins = end;
                while ins > start + 1 && lines[ins - 1].trim().is_empty() {
                    ins -= 1;
                }
                lines.insert(ins, line);
                end += 1;
            }
        }
    }
    let mut out = lines.join("\n");
    out.push('\n');
    out
}

/// Make `app` (a desktop id) the default for every mime type of a category.
pub fn set_category(cat: &Category, app: &str) -> std::io::Result<()> {
    let pairs: Vec<(&str, &str)> = cat.mimes.iter().map(|m| (*m, app)).collect();
    set_defaults(&pairs)
}

pub fn set_defaults(pairs: &[(&str, &str)]) -> std::io::Result<()> {
    let p = mimeapps_path();
    let text = std::fs::read_to_string(&p).unwrap_or_default();
    let new = set_defaults_in(&text, pairs);
    if new == text {
        return Ok(());
    }
    if let Some(d) = p.parent() {
        std::fs::create_dir_all(d)?;
    }
    let tmp = p.with_extension("list.crywm-tmp");
    std::fs::write(&tmp, new)?;
    std::fs::rename(tmp, p)
}

/// Apply a preset to the config (components and apps only; never looks or keys).
pub fn apply_preset(cfg: &mut Config, id: &str) {
    let c = &mut cfg.components;
    match id {
        "de" => {
            *c = crate::config::Components::default();
            if crate::which("tearminal") {
                cfg.general.terminal = "tearminal".into();
            }
        }
        "hybrid" => {
            c.bar = true;
            c.dock = false;
            c.notify = true;
            c.osd = true;
            c.launcher = true;
            c.power = true;
            c.hint = false;
            c.quotes = false;
            if cfg.general.terminal == "tearminal" {
                cfg.general.terminal = first_other_terminal();
            }
        }
        "minimal" => {
            c.bar = false;
            c.dock = false;
            c.hint = false;
            c.quotes = false;
            c.notify = true;
            c.osd = true;
            c.power = true;
            // mod+d must still open something
            c.launcher = !crate::which(&cfg.general.launcher);
        }
        _ => return,
    }
    cfg.general.desktop = id.into();
}

fn first_other_terminal() -> String {
    ["foot", "kitty", "alacritty", "wezterm", "ghostty", "konsole", "gnome-terminal"]
        .into_iter()
        .find(|t| crate::which(t))
        .unwrap_or("tearminal")
        .into()
}

/// The full desktop also makes the cry apps your defaults (when installed).
pub fn preset_defaults(id: &str) -> std::io::Result<Vec<&'static str>> {
    if id != "de" {
        return Ok(vec![]);
    }
    let mut done = vec![];
    for (cat, app) in [(1, "puddle.desktop"), (2, "bleary.desktop"), (0, "weep.desktop")] {
        if has_app(app) {
            set_category(&CATEGORIES[cat], app)?;
            done.push(app);
        }
    }
    Ok(done)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mimeapps_edits_keep_the_rest() {
        let text = "[Added Associations]\nimage/png=gimp.desktop;\n\n[Default Applications]\ntext/plain=vim.desktop;\nimage/png=eog.desktop;\n\n[Removed Associations]\nfoo=bar;\n";
        let out = set_defaults_in(text, &[("image/png", "bleary.desktop"), ("inode/directory", "puddle.desktop")]);
        assert!(out.contains("[Added Associations]\nimage/png=gimp.desktop;"));
        assert!(out.contains("text/plain=vim.desktop;"));
        assert_eq!(get_default(&out, "image/png").as_deref(), Some("bleary.desktop"));
        assert_eq!(get_default(&out, "inode/directory").as_deref(), Some("puddle.desktop"));
        assert!(out.contains("[Removed Associations]\nfoo=bar;"));
        // the new key stays inside its section
        let i = out.find("inode/directory").unwrap();
        assert!(i < out.find("[Removed Associations]").unwrap());
        let fresh = set_defaults_in("", &[("a/b", "x.desktop")]);
        assert_eq!(fresh, "[Default Applications]\na/b=x.desktop;\n");
    }

    #[test]
    fn presets() {
        let mut c = Config::default();
        apply_preset(&mut c, "minimal");
        assert!(!c.components.bar && !c.components.dock && c.components.notify);
        assert_eq!(c.general.desktop, "minimal");
        let theme = c.look.theme.clone();
        apply_preset(&mut c, "de");
        assert!(c.components.bar && c.components.dock);
        assert_eq!(c.look.theme, theme);
    }

    #[test]
    fn night() {
        let mut n = crate::config::Night { enabled: true, ..Default::default() };
        assert!(n.active_at(21 * 60) && n.active_at(3 * 60) && !n.active_at(12 * 60));
        n.from = "08:00".into();
        n.to = "09:00".into();
        assert!(n.active_at(8 * 60 + 30) && !n.active_at(9 * 60));
        let w = crate::config::kelvin_rgb(6500);
        assert!(w.iter().all(|v| *v > 0.95));
        let warm = crate::config::kelvin_rgb(3400);
        assert!(warm[0] > warm[1] && warm[1] > warm[2]);
    }
}

/// An installed app that says it opens some file types.
#[derive(Clone, Debug)]
pub struct App {
    /// "puddle.desktop"
    pub id: String,
    pub name: String,
    pub mimes: Vec<String>,
}

/// Every visible app with a MimeType line (first file with an id wins).
pub fn installed_apps() -> Vec<App> {
    let mut out: Vec<App> = vec![];
    for dir in app_dirs() {
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        let mut files: Vec<_> = rd.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "desktop")).collect();
        files.sort();
        for f in files {
            let id = f.file_name().unwrap_or_default().to_string_lossy().to_string();
            if out.iter().any(|a| a.id == id) {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&f) else { continue };
            let mut name = None;
            let mut mimes = vec![];
            let mut hidden = false;
            let mut in_entry = false;
            for l in text.lines() {
                let l = l.trim();
                if l.starts_with('[') {
                    in_entry = l == "[Desktop Entry]";
                    continue;
                }
                if !in_entry {
                    continue;
                }
                if let Some(v) = l.strip_prefix("Name=") {
                    name.get_or_insert_with(|| v.to_string());
                } else if let Some(v) = l.strip_prefix("MimeType=") {
                    mimes = v.split(';').filter(|s| !s.is_empty()).map(String::from).collect();
                } else if l == "NoDisplay=true" || l == "Hidden=true" {
                    hidden = true;
                }
            }
            if hidden || mimes.is_empty() {
                // still remember the id so a lower-priority copy can't sneak in
                out.push(App { id, name: String::new(), mimes: vec![] });
                continue;
            }
            out.push(App { id, name: name.unwrap_or_default(), mimes });
        }
    }
    out.retain(|a| !a.mimes.is_empty());
    out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    out
}

/// Apps that open the first mime type of a category.
pub fn apps_for<'a>(apps: &'a [App], cat: &Category) -> Vec<&'a App> {
    apps.iter().filter(|a| a.mimes.iter().any(|m| m == cat.mimes[0])).collect()
}
