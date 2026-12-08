//! Per-app configs: `~/.config/crywm/<app>.toml`.
//! An app counts as "configured" once its file exists — that's what the hint
//! banner checks. "Skip" just writes the defaults.

use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::path::PathBuf;

pub fn dir() -> PathBuf {
    crate::config::config_path().parent().map(PathBuf::from).unwrap_or_default()
}

pub trait AppConfig: Serialize + DeserializeOwned + Default {
    const NAME: &'static str;
    const TITLE: &'static str;

    fn path() -> PathBuf {
        dir().join(format!("{}.toml", Self::NAME))
    }
    /// program name, for the file header
    fn program() -> String {
        format!("cry-{}", Self::NAME)
    }
    fn exists() -> bool {
        Self::path().is_file()
    }
    /// Defaults when the file is missing or broken (a broken file is reported on stderr).
    fn load() -> Self {
        match std::fs::read_to_string(Self::path()) {
            Ok(t) => toml::from_str(&t).unwrap_or_else(|e| {
                eprintln!("{}: {e}", Self::path().display());
                Self::default()
            }),
            Err(_) => Self::default(),
        }
    }
    fn save(&self) -> std::io::Result<()> {
        std::fs::create_dir_all(dir())?;
        let body = toml::to_string_pretty(self).map_err(std::io::Error::other)?;
        let head = format!("# {} config — changes apply live. Edit here or run: crywm-setup --page {}\n\n", Self::program(), Self::NAME);
        std::fs::write(Self::path(), head + &body)
    }
}

/// Modification time of a file, for cheap live-reload polling.
pub fn mtime(p: &std::path::Path) -> Option<std::time::SystemTime> {
    std::fs::metadata(p).and_then(|m| m.modified()).ok()
}

// ───────────────────────────── bar ─────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct BarConfig {
    /// "top" or "bottom"
    pub position: String,
    pub height: u32,
    /// detached pill with rounded corners and a gap around it
    pub floating: bool,
    pub margin: i32,
    pub radius: f32,
    /// background opacity 0..1
    pub opacity: f32,
    pub font_size: f32,
    /// modules: workspaces, layout, title, clock, date, cpu, memory, temperature,
    /// network, volume, brightness, battery, notifications, power, launcher, spacer
    pub left: Vec<String>,
    pub center: Vec<String>,
    pub right: Vec<String>,
    /// strftime-style: %H %M %S %I %p %a %A %d %b %B %m %Y %y %e
    pub clock_format: String,
    pub date_format: String,
    /// "dots", "numbers" or "roman"
    pub workspace_style: String,
    /// show all 9 workspaces, not only used ones
    pub show_empty_workspaces: bool,
    /// colored accent line under the bar
    pub accent_line: bool,
    /// show icons next to values (cpu, memory, ...)
    pub icons: bool,
}

impl Default for BarConfig {
    fn default() -> Self {
        BarConfig {
            position: "top".into(),
            height: 34,
            floating: true,
            margin: 8,
            radius: 12.0,
            opacity: 0.86,
            font_size: 13.5,
            left: vec!["launcher".into(), "workspaces".into(), "layout".into()],
            center: vec!["title".into()],
            right: vec![
                "cpu".into(),
                "memory".into(),
                "network".into(),
                "volume".into(),
                "battery".into(),
                "clock".into(),
                "power".into(),
            ],
            clock_format: "%H:%M".into(),
            date_format: "%a %d %b".into(),
            workspace_style: "dots".into(),
            show_empty_workspaces: false,
            accent_line: false,
            icons: true,
        }
    }
}

impl AppConfig for BarConfig {
    const NAME: &'static str = "bar";
    const TITLE: &'static str = "Bar";
}

pub const BAR_MODULES: &[(&str, &str)] = &[
    ("launcher", "crywm button that opens the launcher"),
    ("workspaces", "workspace dots / numbers, click to switch"),
    ("layout", "current layout, click to cycle"),
    ("title", "focused window title"),
    ("clock", "time"),
    ("date", "date"),
    ("cpu", "CPU usage"),
    ("memory", "RAM usage"),
    ("temperature", "CPU temperature"),
    ("network", "wifi / ethernet"),
    ("volume", "volume, scroll to change, click to mute"),
    ("brightness", "screen brightness, scroll to change"),
    ("battery", "battery level"),
    ("notifications", "notification bell, click for do-not-disturb"),
    ("power", "power menu button"),
    ("spacer", "empty space"),
];

// ───────────────────────────── dock ─────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct DockConfig {
    /// "bottom", "left" or "right"
    pub position: String,
    pub icon_size: u32,
    /// how big icons grow under the mouse (1 = off)
    pub magnify: f32,
    /// slide away until the mouse touches the screen edge
    pub autohide: bool,
    /// .desktop ids (e.g. "firefox", "org.gnome.Nautilus") or commands
    pub pinned: Vec<String>,
    pub show_running: bool,
    pub opacity: f32,
    pub radius: f32,
    pub margin: i32,
    /// tiled windows keep out of the dock's area
    pub reserve_space: bool,
}

impl Default for DockConfig {
    fn default() -> Self {
        DockConfig {
            position: "bottom".into(),
            icon_size: 44,
            magnify: 1.55,
            autohide: true,
            pinned: default_pins(),
            show_running: true,
            opacity: 0.8,
            radius: 18.0,
            margin: 8,
            reserve_space: false,
        }
    }
}

/// Terminal, browser, files and the setup app — whatever is installed.
fn default_pins() -> Vec<String> {
    let mut v = vec![];
    let term = crate::config::Config::load().map(|c| c.general.terminal).unwrap_or_default();
    let term = term.split_whitespace().next().unwrap_or("").to_string();
    if !term.is_empty() {
        v.push(term);
    }
    let first = |c: &[&str]| c.iter().find(|b| crate::which(b)).map(|s| s.to_string());
    if let Some(b) = first(&["firefox", "firefox-bin", "librewolf", "chromium", "brave", "google-chrome-stable"]) {
        v.push(b);
    }
    if let Some(f) = first(&["thunar", "nautilus", "pcmanfm", "dolphin", "nemo"]) {
        v.push(f);
    }
    v.push("crywm-setup".into());
    v
}

impl AppConfig for DockConfig {
    const NAME: &'static str = "dock";
    const TITLE: &'static str = "Dock";
}

// ───────────────────────────── notify ─────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct NotifyConfig {
    /// "top-right", "top-left", "top-center", "bottom-right", "bottom-left", "bottom-center"
    pub position: String,
    pub width: u32,
    /// default timeout when the app doesn't pick one
    pub timeout_ms: u32,
    pub max_visible: usize,
    pub show_icons: bool,
    /// critical notifications stay until clicked
    pub critical_sticky: bool,
    /// do not disturb: keep notifications in history, show no popups (critical still shows)
    pub dnd: bool,
    pub radius: f32,
    pub opacity: f32,
    /// how many past notifications to keep
    pub history: usize,
}

impl Default for NotifyConfig {
    fn default() -> Self {
        NotifyConfig {
            position: "top-right".into(),
            width: 380,
            timeout_ms: 5000,
            max_visible: 5,
            show_icons: true,
            critical_sticky: true,
            dnd: false,
            radius: 14.0,
            opacity: 0.94,
            history: 50,
        }
    }
}

impl AppConfig for NotifyConfig {
    const NAME: &'static str = "notify";
    const TITLE: &'static str = "Notifications";
}

// ───────────────────────────── launcher ─────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct LauncherConfig {
    pub width: u32,
    pub max_results: usize,
    pub show_icons: bool,
    pub font_size: f32,
    /// "=2+2" shows the answer
    pub calculator: bool,
    /// ">htop" runs a command (in the terminal with ">>")
    pub run_commands: bool,
    /// most used apps float to the top
    pub remember_usage: bool,
    /// dim the screen behind the launcher
    pub dim_background: bool,
}

impl Default for LauncherConfig {
    fn default() -> Self {
        LauncherConfig {
            width: 640,
            max_results: 8,
            show_icons: true,
            font_size: 16.0,
            calculator: true,
            run_commands: true,
            remember_usage: true,
            dim_background: true,
        }
    }
}

impl AppConfig for LauncherConfig {
    const NAME: &'static str = "launcher";
    const TITLE: &'static str = "Launcher";
}

// ───────────────────────────── osd ─────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct OsdConfig {
    /// "bottom", "center", "top"
    pub position: String,
    pub timeout_ms: u32,
    pub width: u32,
    /// volume step for the bar's scroll wheel and media keys without a number
    pub step: u32,
    /// allow volume above 100%
    pub overamplify: bool,
}

impl Default for OsdConfig {
    fn default() -> Self {
        OsdConfig { position: "bottom".into(), timeout_ms: 1400, width: 320, step: 5, overamplify: false }
    }
}

impl AppConfig for OsdConfig {
    const NAME: &'static str = "osd";
    const TITLE: &'static str = "Volume & brightness OSD";
}

// ───────────────────────────── tearminal ─────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct TearminalConfig {
    pub font_family: String,
    pub font_size: f32,
    /// line height as a multiple of the font size
    pub line_height: f32,
    /// space between the window edge and the text
    pub padding: f32,
    /// background opacity 0..1
    pub opacity: f32,
    /// colors: "crywm" (follows your crywm theme), "tokyonight", "catppuccin",
    /// "gruvbox", "nord", "dracula", "rosepine"
    pub palette: String,
    /// "block", "beam" or "underline"
    pub cursor: String,
    pub cursor_blink: bool,
    pub scrollback: usize,
    /// program to run ("" = sob if installed, else $SHELL)
    pub shell: String,
    /// selecting text copies it
    pub copy_on_select: bool,
    /// draw box-drawing / block characters ourselves so lines connect
    pub crisp_boxes: bool,
}

impl Default for TearminalConfig {
    fn default() -> Self {
        TearminalConfig {
            font_family: "JetBrains Mono".into(),
            font_size: 14.0,
            line_height: 1.22,
            padding: 12.0,
            opacity: 0.94,
            palette: "crywm".into(),
            cursor: "beam".into(),
            cursor_blink: true,
            scrollback: 20000,
            shell: String::new(),
            copy_on_select: true,
            crisp_boxes: true,
        }
    }
}

impl AppConfig for TearminalConfig {
    const NAME: &'static str = "tearminal";
    const TITLE: &'static str = "tearminal";
    fn program() -> String {
        "tearminal".into()
    }
}

// ───────────────────────────── power ─────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct PowerConfig {
    /// command for "lock"; empty hides the button
    pub lock_cmd: String,
    pub show_suspend: bool,
    pub show_hibernate: bool,
    /// ask again before reboot / shutdown / log out
    pub confirm: bool,
}

impl Default for PowerConfig {
    fn default() -> Self {
        let lock = ["cry-lock", "swaylock -f", "gtklock", "hyprlock"]
            .iter()
            .find(|c| crate::which(c.split_whitespace().next().unwrap_or("")))
            .map(|s| s.to_string())
            .unwrap_or_default();
        PowerConfig { lock_cmd: lock, show_suspend: true, show_hibernate: false, confirm: true }
    }
}

impl AppConfig for PowerConfig {
    const NAME: &'static str = "power";
    const TITLE: &'static str = "Power menu";
}

/// (component, title, has its own config file)
pub const COMPONENTS: &[(&str, &str, &str)] = &[
    ("bar", "Bar", "workspaces, title, clock, stats"),
    ("dock", "Dock", "pinned and running apps"),
    ("notify", "Notifications", "popups for notify-send & apps"),
    ("osd", "OSD", "volume / brightness pop-up"),
    ("launcher", "Launcher", "search apps, run, calculate"),
    ("power", "Power menu", "lock, log out, reboot, shut down"),
    ("hint", "Setup hints", "offers to configure new apps"),
    ("quotes", "Desktop quotes", "a quote on each monitor's wallpaper"),
];

/// Is there a config file for this component? (hint has none, it's always "configured")
pub fn configured(name: &str) -> bool {
    match name {
        "bar" => BarConfig::exists(),
        "dock" => DockConfig::exists(),
        "notify" => NotifyConfig::exists(),
        "osd" => OsdConfig::exists(),
        "launcher" => LauncherConfig::exists(),
        "power" => PowerConfig::exists(),
        _ => true,
    }
}

/// Write defaults for a component (the hint banner's "Skip").
pub fn write_defaults(name: &str) -> std::io::Result<()> {
    match name {
        "bar" => BarConfig::default().save(),
        "dock" => DockConfig::default().save(),
        "notify" => NotifyConfig::default().save(),
        "osd" => OsdConfig::default().save(),
        "launcher" => LauncherConfig::default().save(),
        "power" => PowerConfig::default().save(),
        _ => Ok(()),
    }
}
