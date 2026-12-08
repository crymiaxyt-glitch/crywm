//! The crywm plugin store. Plugins live in a GitHub repo (`store/` of crywm):
//! anyone can submit one with a pull request, and nothing is listed until it's
//! merged. Content plugins (theme, wallpapers, preset) can't run anything.
//! Code plugins (bar-module, script, launcher) run a program from their folder;
//! the store marks them and asks before installing.
//!
//! Layout on the server:  index.json, plugins/<id>/plugin.toml, plugins/<id>/<files>
//! Installed:             ~/.local/share/crywm/plugins/<id>/  (wallpapers go to the
//!                        wallpaper folder under plugin-<id>/ so the cycler finds them)
use serde::{Deserialize, Serialize};
use std::{
    path::{Path, PathBuf},
    process::Command,
};

pub const DEFAULT_URL: &str = "https://raw.githubusercontent.com/crymiaxyt-glitch/crywm/main/store";
pub const SUBMIT_URL: &str = "https://github.com/crymiaxyt-glitch/crywm/blob/main/store/CONTRIBUTING.md";
/// where people can read a plugin before installing it
pub fn source_url(id: &str) -> String {
    format!("https://github.com/crymiaxyt-glitch/crywm/tree/main/store/plugins/{id}")
}

/// per file; wallpapers are the big ones
const MAX_FILE: u64 = 12 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Entry {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub description: String,
    /// "theme", "wallpapers" or "preset"
    pub kind: String,
    #[serde(default)]
    pub version: String,
    /// files besides plugin.toml, relative to the plugin folder
    #[serde(default)]
    pub files: Vec<String>,
    /// made by the crywm team (set by build_index.py, not by the plugin)
    #[serde(default)]
    pub featured: bool,
    /// theme colours, so the store can preview them before installing
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub theme: Option<ThemeColors>,
    /// code plugins: what runs
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<Run>,
}

/// `[run]` in plugin.toml, for bar-module, script and launcher plugins.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct Run {
    /// a file in the plugin folder (made executable on install)
    pub exec: String,
    /// bar-module: seconds between runs (min 1)
    #[serde(default)]
    pub interval: u64,
    /// bar-module: a command run when the module is clicked
    #[serde(default)]
    pub click: String,
    /// launcher: typing "<keyword> something" asks the plugin
    #[serde(default)]
    pub keyword: String,
}

pub const KINDS: &[&str] = &["theme", "wallpapers", "preset", "bar-module", "script", "launcher"];

pub fn runs_code(kind: &str) -> bool {
    matches!(kind, "bar-module" | "script" | "launcher")
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct ThemeColors {
    pub active: String,
    pub inactive: String,
    pub bg: String,
    pub bg2: String,
    pub accent2: String,
}

#[derive(Debug, Clone, Deserialize)]
struct Index {
    plugins: Vec<serde_json::Value>,
}

/// plugin.toml
#[derive(Debug, Clone, Deserialize)]
pub struct Manifest {
    /// optional: the folder name is the id
    #[serde(default)]
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub description: String,
    pub kind: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub theme: Option<ThemeColors>,
    /// preset: settings for the `[look]` section (gaps, borders, corners...)
    #[serde(default)]
    pub look: Option<toml::Table>,
    #[serde(default)]
    pub run: Option<Run>,
}

impl Manifest {
    pub fn dir(&self) -> PathBuf {
        plugins_dir().join(&self.id)
    }
    /// the program a code plugin runs, inside its folder
    pub fn exec_path(&self) -> Option<PathBuf> {
        let r = self.run.as_ref()?;
        valid_file(&r.exec, true).then(|| self.dir().join(&r.exec))
    }
}

pub fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 48 && id.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-') && !id.starts_with('-')
}

/// a plain file name with a known extension: no folders, no "..", nothing hidden.
/// Code plugins may also carry scripts and data files.
pub fn valid_file(f: &str, code: bool) -> bool {
    let ext = f.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
    let ok_ext = matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "webp" | "svg" | "md" | "txt")
        || (code && matches!(ext.as_str(), "sh" | "py" | "js" | "rb" | "pl" | "lua" | "json"));
    !f.is_empty() && f.len() <= 96 && !f.starts_with('.') && f.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c)) && ok_ext
}

pub fn valid_color(c: &str) -> bool {
    c.len() == 7 && c.starts_with('#') && c[1..].chars().all(|c| c.is_ascii_hexdigit())
}

pub fn check_entry(e: &Entry) -> Result<(), String> {
    if !valid_id(&e.id) {
        return Err(format!("bad id {:?} (lowercase letters, digits and -)", e.id));
    }
    if !KINDS.contains(&e.kind.as_str()) {
        return Err(format!("{}: unknown kind {:?}", e.id, e.kind));
    }
    let code = runs_code(&e.kind);
    if let Some(f) = e.files.iter().find(|f| !valid_file(f, code)) {
        return Err(format!("{}: file {f:?} isn't allowed", e.id));
    }
    if code {
        let r = e.run.as_ref().ok_or_else(|| format!("{}: needs a [run] table", e.id))?;
        if !e.files.contains(&r.exec) {
            return Err(format!("{}: exec {:?} isn't one of its files", e.id, r.exec));
        }
        if e.kind == "launcher" && (r.keyword.is_empty() || r.keyword.len() > 16 || !r.keyword.chars().all(|c| c.is_alphanumeric())) {
            return Err(format!("{}: a launcher plugin needs a short keyword (letters and digits)", e.id));
        }
    } else if e.run.is_some() {
        return Err(format!("{}: only bar-module, script and launcher plugins can run things", e.id));
    }
    if let Some(t) = &e.theme {
        for c in [&t.active, &t.inactive, &t.bg, &t.bg2, &t.accent2] {
            if !valid_color(c) {
                return Err(format!("{}: colour {c:?} isn't #rrggbb", e.id));
            }
        }
    }
    if e.kind == "theme" && e.theme.is_none() {
        return Err(format!("{}: a theme needs a [theme] table", e.id));
    }
    Ok(())
}

fn data_dir() -> PathBuf {
    std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".local/share"))
        .join("crywm")
}

pub fn plugins_dir() -> PathBuf {
    data_dir().join("plugins")
}

/// where plugins go (separate so tests don't touch the environment)
struct Dirs {
    plugins: PathBuf,
    walls: PathBuf,
}

impl Dirs {
    fn user() -> Dirs {
        Dirs { plugins: plugins_dir(), walls: crate::walls::wall_dir() }
    }
    fn walls_of(&self, id: &str) -> PathBuf {
        self.walls.join(format!("plugin-{id}"))
    }
}

fn base(url: &str) -> String {
    let u = if url.is_empty() { DEFAULT_URL } else { url };
    u.trim_end_matches('/').to_string()
}

fn get(url: &str) -> Result<Vec<u8>, String> {
    // a local folder works too (testing, or your own store)
    if let Some(p) = url.strip_prefix("file://") {
        return std::fs::read(p).map_err(|e| format!("{p}: {e}"));
    }
    let out = Command::new("curl")
        .args(["-fsSL", "--max-time", "60", "--max-filesize", &MAX_FILE.to_string(), url])
        .output()
        .map_err(|e| format!("curl: {e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(if err.is_empty() { format!("couldn't download {url}") } else { err });
    }
    Ok(out.stdout)
}

/// Everything in the store. Entries that break the rules are dropped.
pub fn fetch(url: &str) -> Result<Vec<Entry>, String> {
    let bytes = get(&format!("{}/index.json", base(url)))?;
    let idx: Index = serde_json::from_slice(&bytes).map_err(|e| format!("the store's index is broken: {e}"))?;
    // one bad entry only hides that plugin, not the whole store
    Ok(idx
        .plugins
        .into_iter()
        .filter_map(|v| serde_json::from_value::<Entry>(v).ok())
        .filter(|e| check_entry(e).is_ok())
        .collect())
}

/// The GitHub repo the store lives in (its "likes" issues too).
pub const REPO: &str = "crymiaxyt-glitch/crywm";

/// A plugin's likes: 👍 on its "likes: <id>" issue (made by a GitHub Action).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Likes {
    pub count: u32,
    /// the issue page, where a 👍 is a like
    pub url: String,
}

/// Turn GitHub's issue list into likes per plugin id.
pub fn parse_likes(json: &[u8]) -> Result<std::collections::HashMap<String, Likes>, String> {
    let v: serde_json::Value = serde_json::from_slice(json).map_err(|e| format!("likes: {e}"))?;
    let arr = v.as_array().ok_or("likes: not a list")?;
    let mut out = std::collections::HashMap::new();
    for i in arr {
        let Some(id) = i["title"].as_str().and_then(|t| t.strip_prefix("likes: ")) else { continue };
        if !valid_id(id.trim()) {
            continue;
        }
        let count = i["reactions"]["+1"].as_u64().unwrap_or(0) as u32;
        let url = i["html_url"].as_str().unwrap_or("").to_string();
        out.insert(id.trim().to_string(), Likes { count, url });
    }
    Ok(out)
}

fn likes_cache() -> PathBuf {
    std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".cache"))
        .join("crywm/store-likes.json")
}

/// Likes for every plugin. GitHub allows 60 anonymous calls an hour, so the
/// answer is kept for 10 minutes (`fresh` skips that).
pub fn likes(fresh: bool) -> Result<std::collections::HashMap<String, Likes>, String> {
    let cache = likes_cache();
    let young = cache.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|a| a < std::time::Duration::from_secs(600));
    if young && !fresh {
        if let Ok(b) = std::fs::read(&cache) {
            if let Ok(m) = parse_likes(&b) {
                return Ok(m);
            }
        }
    }
    let url = std::env::var("CRYWM_STORE_LIKES").unwrap_or_else(|_| format!("https://api.github.com/repos/{REPO}/issues?labels=likes&state=open&per_page=100"));
    match get(&url) {
        Ok(b) => {
            let m = parse_likes(&b)?;
            if let Some(d) = cache.parent() {
                let _ = std::fs::create_dir_all(d);
            }
            let _ = std::fs::write(&cache, &b);
            Ok(m)
        }
        // offline or rate limited: an old answer beats none
        Err(e) => std::fs::read(&cache).ok().and_then(|b| parse_likes(&b).ok()).ok_or(e),
    }
}

/// Plugins you liked from this computer (so the heart stays filled).
fn liked_file() -> PathBuf {
    data_dir().join("store-liked")
}

pub fn liked() -> std::collections::HashSet<String> {
    std::fs::read_to_string(liked_file()).unwrap_or_default().lines().map(str::trim).filter(|l| valid_id(l)).map(String::from).collect()
}

pub fn set_liked(id: &str) {
    let mut l = liked();
    if l.insert(id.to_string()) {
        let mut v: Vec<_> = l.into_iter().collect();
        v.sort();
        let f = liked_file();
        if let Some(d) = f.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        let _ = std::fs::write(f, v.join("\n") + "\n");
    }
}

/// Download a plugin. A preset or theme is applied separately (see `apply`).
pub fn install(url: &str, e: &Entry) -> Result<(), String> {
    install_in(&Dirs::user(), url, e)
}

fn install_in(d: &Dirs, url: &str, e: &Entry) -> Result<(), String> {
    check_entry(e)?;
    let src = format!("{}/plugins/{}", base(url), e.id);
    let manifest = get(&format!("{src}/plugin.toml"))?;
    let m: Manifest = toml::from_str(&String::from_utf8_lossy(&manifest)).map_err(|err| format!("{}: plugin.toml: {err}", e.id))?;
    if (!m.id.is_empty() && m.id != e.id) || m.kind != e.kind || m.run != e.run {
        return Err(format!("{}: plugin.toml doesn't match the index", e.id));
    }
    let dir = d.plugins.join(&e.id);
    let tmp = d.plugins.join(format!(".{}.part", e.id));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).map_err(|err| err.to_string())?;
    let fail = |err: String| {
        let _ = std::fs::remove_dir_all(&tmp);
        err
    };
    std::fs::write(tmp.join("plugin.toml"), &manifest).map_err(|err| fail(err.to_string()))?;
    for f in &e.files {
        let bytes = get(&format!("{src}/{f}")).map_err(&fail)?;
        std::fs::write(tmp.join(f), bytes).map_err(|err| fail(err.to_string()))?;
    }
    if let Some(r) = &e.run {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(tmp.join(&r.exec), std::fs::Permissions::from_mode(0o755));
    }
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::rename(&tmp, &dir).map_err(|err| fail(err.to_string()))?;
    if e.kind == "wallpapers" {
        let w = d.walls_of(&e.id);
        std::fs::create_dir_all(&w).map_err(|err| err.to_string())?;
        for f in e.files.iter().filter(|f| !f.ends_with(".md")) {
            std::fs::copy(dir.join(f), w.join(f)).map_err(|err| err.to_string())?;
        }
    }
    Ok(())
}

pub fn remove(id: &str) -> Result<(), String> {
    remove_in(&Dirs::user(), id)
}

fn remove_in(d: &Dirs, id: &str) -> Result<(), String> {
    if !valid_id(id) {
        return Err("bad id".into());
    }
    let _ = std::fs::remove_dir_all(d.walls_of(id));
    std::fs::remove_dir_all(d.plugins.join(id)).map_err(|e| e.to_string())
}

pub fn read_manifest(dir: &Path) -> Option<Manifest> {
    let mut m: Manifest = toml::from_str(&std::fs::read_to_string(dir.join("plugin.toml")).ok()?).ok()?;
    let folder = dir.file_name()?.to_str()?.to_string();
    if !m.id.is_empty() && m.id != folder {
        return None;
    }
    m.id = folder;
    valid_id(&m.id).then_some(m)
}

/// Installed plugins, by name.
pub fn installed() -> Vec<Manifest> {
    installed_in(&plugins_dir())
}

fn installed_in(dir: &Path) -> Vec<Manifest> {
    let mut v: Vec<Manifest> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|d| read_manifest(&d.path()))
        .collect();
    v.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    v
}

pub fn is_installed(id: &str) -> bool {
    valid_id(id) && plugins_dir().join(id).join("plugin.toml").is_file()
}

/// Use an installed theme or preset now (changes the crywm config).
/// Returns what changed, for a message.
pub fn apply(cfg: &mut crate::config::Config, m: &Manifest) -> Result<String, String> {
    match m.kind.as_str() {
        "theme" => {
            let t = m.theme.as_ref().ok_or("no colours")?;
            let l = &mut cfg.look;
            l.theme = m.id.clone();
            l.active = t.active.clone();
            l.inactive = t.inactive.clone();
            l.background = t.bg.clone();
            l.background2 = t.bg2.clone();
            if !l.active_gradient.is_empty() {
                l.active_gradient = t.accent2.clone();
            }
            Ok(format!("theme {}", m.name))
        }
        "preset" => {
            let patch = m.look.as_ref().ok_or("this preset changes nothing")?;
            let mut look = toml::Value::try_from(&cfg.look).map_err(|e| e.to_string())?;
            let table = look.as_table_mut().ok_or("look")?;
            let mut n = 0;
            for (k, v) in patch {
                // only settings that exist, with the same type; never file paths
                if k == "wallpaper" || k == "theme" {
                    continue;
                }
                if let Some(old) = table.get(k) {
                    if old.type_str() == v.type_str() {
                        table.insert(k.clone(), v.clone());
                        n += 1;
                    }
                }
            }
            cfg.look = look.try_into().map_err(|e: toml::de::Error| e.to_string())?;
            Ok(format!("{} ({n} settings)", m.name))
        }
        "wallpapers" => Ok(format!("{}: wallpapers are in your wallpaper folder; mod+w cycles them", m.name)),
        _ => Ok(format!("{} is on", m.name)),
    }
}

#[cfg(test)]
mod tests {

    #[test]
    fn likes_from_github() {
        let j = br#"[{"title":"likes: peach","html_url":"https://x/1","reactions":{"+1":4}},{"title":"bug","html_url":"u","reactions":{"+1":9}},{"title":"likes: ../bad","reactions":{"+1":1}}]"#;
        let m = parse_likes(j).unwrap();
        assert_eq!(m.len(), 1);
        assert_eq!(m["peach"], Likes { count: 4, url: "https://x/1".into() });
    }

    use super::*;

    #[test]
    fn rules() {
        assert!(valid_id("rainy-night2"));
        assert!(!valid_id("../x") && !valid_id("Big") && !valid_id("") && !valid_id("-a"));
        assert!(valid_file("dunes_01.jpg", false) && valid_file("README.md", false));
        assert!(!valid_file("../a.png", true) && !valid_file("a/b.png", true) && !valid_file(".x.png", true) && !valid_file("a.toml", true));
        assert!(!valid_file("run.sh", false) && valid_file("run.sh", true));
        assert!(valid_color("#a1b2c3") && !valid_color("red") && !valid_color("#12345"));
    }

    #[test]
    fn preset_only_touches_known_look_keys() {
        let mut cfg = crate::config::Config::default();
        let before_binds = cfg.binds.clone();
        let m: Manifest = toml::from_str(
            r##"
            id = "zen"
            name = "Zen"
            kind = "preset"
            [look]
            gaps = 0
            border = 1
            wallpaper = "/etc/passwd"
            no_such_key = 5
            "##,
        )
        .unwrap();
        let wall = cfg.look.wallpaper.clone();
        let msg = apply(&mut cfg, &m).unwrap();
        assert!(msg.contains("2 settings"), "{msg}");
        assert_eq!((cfg.look.gaps, cfg.look.border), (0, 1));
        assert_eq!(cfg.look.wallpaper, wall);
        assert_eq!(cfg.binds, before_binds);
    }

    /// install + remove from a local store (file://), into a throwaway data dir
    #[test]
    fn install_and_remove() {
        let tmp = std::env::temp_dir().join(format!("crystore-test-{}", std::process::id()));
        let srv = tmp.join("srv");
        let pd = srv.join("plugins/dunes");
        std::fs::create_dir_all(&pd).unwrap();
        std::fs::write(pd.join("plugin.toml"), "id = \"dunes\"\nname = \"Dunes\"\nkind = \"wallpapers\"\n").unwrap();
        std::fs::write(pd.join("dunes.png"), b"not really a png").unwrap();
        let e = Entry {
            id: "dunes".into(),
            name: "Dunes".into(),
            author: String::new(),
            description: String::new(),
            kind: "wallpapers".into(),
            version: String::new(),
            files: vec!["dunes.png".into()],
            featured: false,
            theme: None,
            run: None,
        };
        let broken = serde_json::json!({ "id": "x", "name": 5, "kind": "theme" });
        std::fs::write(srv.join("index.json"), serde_json::to_string(&serde_json::json!({ "plugins": [e, broken] })).unwrap()).unwrap();
        let d = Dirs { plugins: tmp.join("plugins"), walls: tmp.join("walls") };
        let url = format!("file://{}", srv.display());
        let list = fetch(&url).unwrap();
        assert_eq!(list, vec![e.clone()]);
        install_in(&d, &url, &e).unwrap();
        assert!(d.plugins.join("dunes/plugin.toml").is_file());
        assert!(d.walls.join("plugin-dunes/dunes.png").is_file());
        assert_eq!(installed_in(&d.plugins).len(), 1);
        // a manifest that lies about its id is refused
        let mut bad = e.clone();
        bad.id = "other".into();
        std::fs::create_dir_all(srv.join("plugins/other")).unwrap();
        std::fs::copy(pd.join("plugin.toml"), srv.join("plugins/other/plugin.toml")).unwrap();
        assert!(install_in(&d, &url, &bad).is_err());
        assert!(!d.plugins.join("other").exists());
        remove_in(&d, "dunes").unwrap();
        assert!(!d.plugins.join("dunes").exists() && !d.walls.join("plugin-dunes").exists());
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn code_plugins() {
        let tmp = std::env::temp_dir().join(format!("crystore-code-{}", std::process::id()));
        let srv = tmp.join("srv");
        let pd = srv.join("plugins/up");
        std::fs::create_dir_all(&pd).unwrap();
        // no id line: the folder is the id
        std::fs::write(pd.join("plugin.toml"), "name = \"Up\"\nkind = \"bar-module\"\n[run]\nexec = \"up.sh\"\ninterval = 5\n").unwrap();
        std::fs::write(pd.join("up.sh"), "#!/bin/sh\necho hi\n").unwrap();
        let run = Run { exec: "up.sh".into(), interval: 5, ..Default::default() };
        let mut e = Entry {
            id: "up".into(),
            name: "Up".into(),
            author: String::new(),
            description: String::new(),
            kind: "bar-module".into(),
            version: String::new(),
            files: vec!["up.sh".into()],
            featured: false,
            theme: None,
            run: Some(run.clone()),
        };
        let d = Dirs { plugins: tmp.join("plugins"), walls: tmp.join("walls") };
        let url = format!("file://{}", srv.display());
        install_in(&d, &url, &e).unwrap();
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(d.plugins.join("up/up.sh")).unwrap().permissions().mode();
        assert!(mode & 0o111 != 0, "made executable");
        let m = read_manifest(&d.plugins.join("up")).unwrap();
        assert_eq!(m.id, "up");
        // the index can't claim something else runs
        e.run = Some(Run { exec: "other.sh".into(), ..run.clone() });
        assert!(check_entry(&e).is_err());
        // content plugins can't run things or carry scripts
        e.kind = "theme".into();
        e.run = None;
        assert!(check_entry(&e).is_err());
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn theme_applies_colours() {
        let mut cfg = crate::config::Config::default();
        let m: Manifest = toml::from_str(
            r##"
            id = "peach"
            name = "Peach"
            kind = "theme"
            [theme]
            active = "#ffb38a"
            inactive = "#3a2f2a"
            bg = "#211a17"
            bg2 = "#120e0c"
            accent2 = "#ff7a90"
            "##,
        )
        .unwrap();
        apply(&mut cfg, &m).unwrap();
        assert_eq!(cfg.look.active, "#ffb38a");
        assert_eq!(cfg.look.theme, "peach");
    }
}
