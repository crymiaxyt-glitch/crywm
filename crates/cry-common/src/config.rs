//! crywm configuration: `~/.config/crywm/config` (TOML).

use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, path::PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub general: General,
    pub look: Look,
    pub input: Input,
    /// key combo -> action, e.g. "mod+Return" = "terminal"
    pub binds: BTreeMap<String, String>,
    /// per-app rules, matched on app_id / title (substring, case-insensitive)
    pub rules: Vec<Rule>,
    /// which cry-* apps crywm runs (each has its own `<name>.toml` next to this file)
    pub components: Components,
    /// per-monitor settings, by connector name (see `crywm-setup` → System → Display)
    pub monitors: Vec<MonitorCfg>,
    /// warmer colours in the evening (real monitors only)
    pub night: Night,
    /// tell me when GitHub has a newer crywm
    pub updates: Updates,
}

/// Update checks against the GitHub repo crywm was built from.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Updates {
    /// check on login and every few hours, and notify when behind
    pub check: bool,
    pub branch: String,
    /// "owner/repo" on GitHub; empty = the repo this build was cloned from
    pub repo: String,
}

impl Default for Updates {
    fn default() -> Self {
        Updates { check: true, branch: "main".into(), repo: String::new() }
    }
}

/// Night light: tints the screen warm between `from` and `to` (24 h clock).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Night {
    pub enabled: bool,
    /// colour temperature at night, in kelvin (6500 = neutral, 3400 = warm)
    pub temperature: u32,
    /// "HH:MM"
    pub from: String,
    pub to: String,
    /// ignore the schedule: warm all the time while enabled
    pub always: bool,
}

impl Default for Night {
    fn default() -> Self {
        Night { enabled: false, temperature: 4000, from: "20:00".into(), to: "07:00".into(), always: false }
    }
}

impl Night {
    /// Is it night at `minutes` past midnight?
    pub fn active_at(&self, minutes: u32) -> bool {
        if !self.enabled {
            return false;
        }
        if self.always {
            return true;
        }
        let parse = |t: &str| -> Option<u32> {
            let (h, m) = t.trim().split_once(':')?;
            Some(h.parse::<u32>().ok()?.min(23) * 60 + m.parse::<u32>().ok()?.min(59))
        };
        let (Some(a), Some(b)) = (parse(&self.from), parse(&self.to)) else { return false };
        if a <= b { (a..b).contains(&minutes) } else { minutes >= a || minutes < b }
    }
}

/// Red/green/blue gains (0..1) for a colour temperature (Tanner Helland's fit).
pub fn kelvin_rgb(k: u32) -> [f64; 3] {
    let t = (k.clamp(1000, 10000) as f64) / 100.0;
    let r = if t <= 66.0 { 255.0 } else { 329.698727446 * (t - 60.0).powf(-0.1332047592) };
    let g = if t <= 66.0 { 99.4708025861 * t.ln() - 161.1195681661 } else { 288.1221695283 * (t - 60.0).powf(-0.0755148492) };
    let b = if t >= 66.0 { 255.0 } else if t <= 19.0 { 0.0 } else { 138.5177312231 * (t - 10.0).ln() - 305.0447927307 };
    [r, g, b].map(|v| (v / 255.0).clamp(0.0, 1.0))
}

/// One monitor. Monitors without an entry use their preferred mode and are
/// placed left to right.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct MonitorCfg {
    /// connector, e.g. "eDP-1", "HDMI-A-1", "DP-2"
    pub name: String,
    pub enabled: bool,
    /// "1920x1080@60" / "2560x1440" ("" = the monitor's preferred mode)
    pub mode: String,
    /// top-left corner in the global layout (None = automatic)
    pub position: Option<[i32; 2]>,
    /// gets workspace 1 and the pointer at startup
    pub primary: bool,
    /// 1.0 = 100 %, 1.25, 1.5, 2.0 ... (bigger text and windows on sharp screens)
    pub scale: f64,
}

impl Default for MonitorCfg {
    fn default() -> Self {
        MonitorCfg { name: String::new(), enabled: true, mode: String::new(), position: None, primary: false, scale: 1.0 }
    }
}

/// Parse "WxH" or "WxH@Hz" → (w, h, Some(hz)).
pub fn parse_mode(s: &str) -> Option<(i32, i32, Option<f64>)> {
    let (size, hz) = match s.split_once('@') {
        Some((a, b)) => (a, Some(b.trim().trim_end_matches("Hz").trim_end_matches("hz").parse::<f64>().ok()?)),
        None => (s, None),
    };
    let (w, h) = size.trim().split_once('x')?;
    Some((w.trim().parse().ok()?, h.trim().parse().ok()?, hz))
}

impl Config {
    pub fn monitor(&self, name: &str) -> Option<&MonitorCfg> {
        self.monitors.iter().find(|m| m.name == name)
    }

    /// Problems a config would have at runtime (shown by `crywm --check`).
    pub fn problems(&self) -> Vec<String> {
        let mut out = vec![];
        for m in &self.monitors {
            if m.name.is_empty() {
                out.push("a [[monitors]] entry has no name".into());
            }
            if !m.mode.is_empty() && parse_mode(&m.mode).is_none() {
                out.push(format!("monitor {}: mode \"{}\" should look like 1920x1080@60", m.name, m.mode));
            }
        }
        if !self.monitors.is_empty() && self.monitors.iter().all(|m| !m.enabled) {
            out.push("every monitor is disabled; crywm will keep the first one on".into());
        }
        out
    }
}

/// The cry-* desktop pieces. crywm starts the enabled daemons, restarts them if
/// they crash and stops them when you switch them off (live, on config reload).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Components {
    /// top/bottom panel: workspaces, title, clock, system stats
    pub bar: bool,
    /// app dock with running indicators and hover magnification
    pub dock: bool,
    /// notification popups (org.freedesktop.Notifications)
    pub notify: bool,
    /// volume / brightness pop-up
    pub osd: bool,
    /// app launcher on mod+d (instead of `general.launcher`)
    pub launcher: bool,
    /// power menu on mod+shift+e
    pub power: bool,
    /// the banner that offers to set up apps you haven't configured yet
    pub hint: bool,
    /// a quote on each monitor's wallpaper
    pub quotes: bool,
}

impl Default for Components {
    fn default() -> Self {
        Components { bar: true, dock: true, notify: true, osd: true, launcher: true, power: true, hint: true, quotes: true }
    }
}

impl Components {
    /// (name, enabled) for every component
    pub fn list(&self) -> [(&'static str, bool); 8] {
        [
            ("bar", self.bar),
            ("dock", self.dock),
            ("notify", self.notify),
            ("osd", self.osd),
            ("launcher", self.launcher),
            ("power", self.power),
            ("hint", self.hint),
            ("quotes", self.quotes),
        ]
    }
    pub fn get_mut(&mut self, name: &str) -> Option<&mut bool> {
        Some(match name {
            "bar" => &mut self.bar,
            "dock" => &mut self.dock,
            "notify" => &mut self.notify,
            "osd" => &mut self.osd,
            "launcher" => &mut self.launcher,
            "power" => &mut self.power,
            "hint" => &mut self.hint,
            "quotes" => &mut self.quotes,
            _ => return None,
        })
    }
    pub fn get(&self, name: &str) -> bool {
        self.list().iter().any(|(n, on)| *n == name && *on)
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Rule {
    pub app_id: String,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub float: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fullscreen: Option<bool>,
    /// 1-9
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workspace: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub opacity: Option<f32>,
    /// [width, height] for floating windows
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<[i32; 2]>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct General {
    /// "super" or "alt"
    #[serde(rename = "mod")]
    pub modkey: String,
    /// "tile", "monocle", "float", "dwindle", "grid" or "center"
    pub layout: String,
    pub terminal: String,
    pub launcher: String,
    pub focus_follows_mouse: bool,
    /// fraction of the screen used by the master column
    pub master_ratio: f64,
    pub autostart: Vec<String>,
    /// where new windows go: "after" (the focused one), "end" or "master"
    pub new_window: String,
    /// apply config changes the moment the file is saved
    pub auto_reload: bool,
    /// lock the screen (cry-lock) after this many idle minutes; 0 = never.
    /// Apps playing video can hold this off (idle-inhibit).
    pub lock_after_minutes: u64,
    /// turn the monitors off after this many idle minutes; 0 = never.
    /// Any key or mouse movement wakes them; video players hold it off.
    pub screen_off_minutes: u64,
    /// the desktop picked in setup: "de" (every cry app), "hybrid", "minimal" ("" = custom)
    pub desktop: String,
    /// start PipeWire (sound, screen sharing) when nothing else did
    pub start_audio: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Look {
    pub theme: String,
    pub gaps: i32,
    pub border: i32,
    pub radius: i32,
    pub shadows: bool,
    pub active: String,
    pub inactive: String,
    pub background: String,
    pub background2: String,
    pub animations: bool,
    pub anim_ms: u64,
    /// image file or folder of images ("" = gradient)
    pub wallpaper: String,
    /// rotate through the folder every N minutes (0 = never)
    pub wallpaper_minutes: u64,

    /// second border color for a gradient on the focused window ("" = solid)
    pub active_gradient: String,
    /// gradient direction in degrees
    pub gradient_angle: f32,
    /// rotate the gradient, degrees per second (0 = still)
    pub gradient_spin: f32,
    /// focused window casts a glow in the accent color
    pub glow: bool,
    pub shadow_size: i32,
    pub shadow_opacity: f32,
    /// 0.0-1.0 opacity of unfocused windows
    pub inactive_opacity: f32,
    /// 0.0-1.0 darken unfocused windows
    pub dim_inactive: f32,
    /// no gaps/border when a workspace has a single tiled window
    pub smart_gaps: bool,
    /// "pop", "fade", "slide" or "none"
    pub open_animation: String,
    /// "slide", "fade" or "none"
    pub workspace_animation: String,
    /// "smooth", "spring" or "linear"
    pub curve: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Input {
    pub kb_layout: String,
    pub kb_variant: String,
    pub kb_options: String,
    pub repeat_delay: i32,
    pub repeat_rate: i32,
    pub cursor_theme: String,
    pub cursor_size: u32,
    pub natural_scroll: bool,
    pub tap_to_click: bool,
    /// -1.0 (slow) .. 1.0 (fast)
    pub pointer_accel: f64,
    pub scroll_speed: f64,
    /// touchpad: swipe sideways with `swipe_fingers` fingers to switch workspace
    pub swipe_workspaces: bool,
    pub swipe_fingers: u32,
    /// swipe left goes to the previous workspace instead of the next
    pub swipe_invert: bool,
}

impl Default for General {
    fn default() -> Self {
        Self {
            modkey: "super".into(),
            layout: "tile".into(),
            terminal: first_installed(&["foot", "kitty", "alacritty", "wezterm", "ghostty", "konsole"], "foot"),
            launcher: first_installed(&["fuzzel", "wofi --show drun", "rofi -show drun", "bemenu-run"], "fuzzel"),
            focus_follows_mouse: true,
            master_ratio: 0.55,
            autostart: vec![],
            new_window: "after".into(),
            auto_reload: true,
            lock_after_minutes: 0,
            screen_off_minutes: 10,
            desktop: String::new(),
            start_audio: true,
        }
    }
}

impl Default for Look {
    fn default() -> Self {
        let t = &THEMES[0];
        Self {
            theme: t.id.into(),
            gaps: 10,
            border: 2,
            radius: 10,
            shadows: true,
            active: t.active.into(),
            inactive: t.inactive.into(),
            background: t.bg.into(),
            background2: t.bg2.into(),
            animations: true,
            anim_ms: 180,
            wallpaper: "~/.local/share/crywm/wallpapers".into(),
            wallpaper_minutes: 0,
            active_gradient: t.accent2.into(),
            gradient_angle: 45.0,
            gradient_spin: 0.0,
            glow: true,
            shadow_size: 24,
            shadow_opacity: 0.55,
            inactive_opacity: 1.0,
            dim_inactive: 0.0,
            smart_gaps: false,
            open_animation: "pop".into(),
            workspace_animation: "slide".into(),
            curve: "smooth".into(),
        }
    }
}

impl Default for Input {
    fn default() -> Self {
        Self {
            kb_layout: "us".into(),
            kb_variant: String::new(),
            kb_options: String::new(),
            repeat_delay: 250,
            repeat_rate: 35,
            cursor_theme: std::env::var("XCURSOR_THEME").unwrap_or_else(|_| "default".into()),
            cursor_size: std::env::var("XCURSOR_SIZE")
                .ok()
                .and_then(|s| s.parse().ok())
                .unwrap_or(24),
            natural_scroll: false,
            tap_to_click: true,
            pointer_accel: 0.0,
            scroll_speed: 1.0,
            swipe_workspaces: true,
            swipe_fingers: 3,
            swipe_invert: false,
        }
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            general: General::default(),
            look: Look::default(),
            input: Input::default(),
            binds: default_binds(),
            rules: vec![
                Rule { app_id: "pavucontrol".into(), float: Some(true), size: Some([720, 480]), ..Default::default() },
                Rule { title: "picture-in-picture".into(), float: Some(true), ..Default::default() },
            ],
            components: Components::default(),
            monitors: vec![],
            night: Night::default(),
            updates: Updates::default(),
        }
    }
}

pub fn default_binds() -> BTreeMap<String, String> {
    let mut b = BTreeMap::new();
    let mut add = |k: &str, v: &str| {
        b.insert(k.to_string(), v.to_string());
    };
    add("mod+Return", "terminal");
    add("mod+d", "launcher");
    add("mod+q", "close");
    add("mod+shift+e", "power");
    add("mod+Escape", "power");
    add("mod+shift+l", "lock");
    add("XF86ScreenSaver", "lock");
    add("XF86AudioRaiseVolume", "volume +5");
    add("XF86AudioLowerVolume", "volume -5");
    add("XF86AudioMute", "volume mute");
    add("XF86AudioMicMute", "volume mic-mute");
    add("XF86MonBrightnessUp", "brightness +5");
    add("XF86MonBrightnessDown", "brightness -5");
    add("mod+shift+r", "reload");
    add("mod+j", "focus next");
    add("mod+k", "focus prev");
    add("mod+shift+j", "swap next");
    add("mod+shift+k", "swap prev");
    add("mod+space", "promote");
    add("mod+h", "ratio -0.05");
    add("mod+l", "ratio +0.05");
    add("mod+t", "layout tile");
    add("mod+m", "layout monocle");
    add("mod+shift+space", "toggle-float");
    add("mod+f", "fullscreen");
    add("mod+Tab", "layout cycle");
    add("mod+w", "wallpaper next");
    add("mod+g", "layout grid");
    add("mod+c", "layout center");
    add("mod+s", "layout dwindle");
    add("mod+Right", "workspace next");
    add("mod+Left", "workspace prev");
    add("mod+ctrl+Left", "move-to-monitor left");
    add("mod+ctrl+Right", "move-to-monitor right");
    add("mod+ctrl+Up", "move-to-monitor up");
    add("mod+ctrl+Down", "move-to-monitor down");
    add("Print", "screenshot");
    for i in 1..=9 {
        add(&format!("mod+{i}"), &format!("workspace {i}"));
        add(&format!("mod+shift+{i}"), &format!("move-to-workspace {i}"));
    }
    b
}

pub struct Theme {
    pub id: &'static str,
    pub name: &'static str,
    pub active: &'static str,
    pub inactive: &'static str,
    pub bg: &'static str,
    pub bg2: &'static str,
    pub accent2: &'static str,
}

pub const THEMES: &[Theme] = &[
    Theme { id: "crimson", name: "Crimson   (crywm's own)", active: "#ff4d6d", inactive: "#3a2a35", bg: "#1f1020", bg2: "#0b0710", accent2: "#c77dff" },
    Theme { id: "mocha", name: "Mocha     (soft pastel)", active: "#cba6f7", inactive: "#45475a", bg: "#1e1e2e", bg2: "#11111b", accent2: "#89b4fa" },
    Theme { id: "tokyo", name: "Tokyo     (night blue)", active: "#7aa2f7", inactive: "#3b4261", bg: "#1a1b26", bg2: "#0f0f17", accent2: "#bb9af7" },
    Theme { id: "rose", name: "Rose      (muted pink)", active: "#ebbcba", inactive: "#403d52", bg: "#232136", bg2: "#191724", accent2: "#c4a7e7" },
    Theme { id: "gruvbox", name: "Gruvbox   (warm retro)", active: "#fabd2f", inactive: "#504945", bg: "#32302f", bg2: "#1d2021", accent2: "#fe8019" },
    Theme { id: "nord", name: "Nord      (arctic)", active: "#88c0d0", inactive: "#4c566a", bg: "#3b4252", bg2: "#242933", accent2: "#b48ead" },
    Theme { id: "mono", name: "Mono      (black & white)", active: "#e6e6e6", inactive: "#333333", bg: "#1a1a1a", bg2: "#050505", accent2: "#777777" },
    Theme { id: "dracula", name: "Dracula   (vampire purple)", active: "#bd93f9", inactive: "#44475a", bg: "#282a36", bg2: "#191a21", accent2: "#ff79c6" },
    Theme { id: "everforest", name: "Everforest (soft green)", active: "#a7c080", inactive: "#475258", bg: "#2d353b", bg2: "#1e2326", accent2: "#83c092" },
    Theme { id: "kanagawa", name: "Kanagawa  (ink & wave)", active: "#7e9cd8", inactive: "#363646", bg: "#1f1f28", bg2: "#16161d", accent2: "#e6c384" },
    Theme { id: "catppuccin", name: "Macchiato (pastel blue)", active: "#8aadf4", inactive: "#494d64", bg: "#24273a", bg2: "#181926", accent2: "#f5bde6" },
    Theme { id: "onedark", name: "One Dark  (editor classic)", active: "#61afef", inactive: "#3e4451", bg: "#282c34", bg2: "#1b1f27", accent2: "#c678dd" },
    Theme { id: "solarized", name: "Solarized (calm teal)", active: "#2aa198", inactive: "#20444f", bg: "#073642", bg2: "#002b36", accent2: "#b58900" },
    Theme { id: "ayu", name: "Ayu       (mirage orange)", active: "#ffcc66", inactive: "#33415e", bg: "#1f2430", bg2: "#171b24", accent2: "#f28779" },
    Theme { id: "oxocarbon", name: "Oxocarbon (IBM carbon)", active: "#ff7eb6", inactive: "#393939", bg: "#262626", bg2: "#161616", accent2: "#78a9ff" },
    Theme { id: "sakura", name: "Sakura    (cherry blossom)", active: "#ffb7c5", inactive: "#4a3540", bg: "#2a1f26", bg2: "#1a1318", accent2: "#ffd6a5" },
    Theme { id: "matrix", name: "Matrix    (terminal green)", active: "#00ff88", inactive: "#1f3a2b", bg: "#0f1a14", bg2: "#050a07", accent2: "#00c3ff" },
    Theme { id: "sunset", name: "Sunset    (orange to pink)", active: "#ff9e64", inactive: "#45303a", bg: "#24161d", bg2: "#140b10", accent2: "#ff4d8d" },
    Theme { id: "ocean", name: "Ocean     (deep teal)", active: "#4fd6be", inactive: "#203a44", bg: "#10202a", bg2: "#08131a", accent2: "#3d8bfd" },
    Theme { id: "synthwave", name: "Synthwave (neon 84)", active: "#f92aad", inactive: "#3b2e5a", bg: "#262335", bg2: "#171520", accent2: "#36f9f6" },
    Theme { id: "material", name: "Material  (ocean palenight)", active: "#c792ea", inactive: "#3a3f58", bg: "#292d3e", bg2: "#1b1e2b", accent2: "#82aaff" },
    Theme { id: "amber", name: "Amber     (old CRT)", active: "#ffb000", inactive: "#3d2f12", bg: "#1c1609", bg2: "#0d0a04", accent2: "#ff6a00" },
];

fn first_installed(cands: &[&str], fallback: &str) -> String {
    let path = std::env::var_os("PATH").unwrap_or_default();
    cands
        .iter()
        .find(|c| {
            let bin = c.split_whitespace().next().unwrap_or("");
            std::env::split_paths(&path).any(|d| d.join(bin).is_file())
        })
        .unwrap_or(&fallback)
        .to_string()
}

pub fn config_path() -> PathBuf {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var_os("HOME").unwrap_or_else(|| "/".into())).join(".config")
        });
    base.join("crywm").join("config")
}

impl Config {
    pub fn load() -> Result<Config, String> {
        let path = config_path();
        let text = std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        let mut cfg: Config = toml::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
        // new default bindings show up in old configs too
        for (k, v) in default_binds() {
            cfg.binds.entry(k).or_insert(v);
        }
        Ok(cfg)
    }

    pub fn save(&self) -> std::io::Result<PathBuf> {
        let path = config_path();
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let body = toml::to_string_pretty(self).map_err(std::io::Error::other)?;
        let header = "# crywm config — edit freely, then press mod+shift+r to reload.\n\
                      # Re-run the setup tutorial any time with: crywm --setup\n\
                      #\n\
                      # Actions for [binds]: terminal, launcher, close, quit, reload,\n\
                      #   focus next|prev, swap next|prev, promote, ratio +0.05|-0.05,\n\
                      #   layout tile|monocle|float|dwindle|grid|center|cycle, toggle-float, fullscreen,\n\
                      #   workspace N|next|prev, move-to-workspace N, wallpaper next, screenshot,\n\
                      #   power, lock, volume +5|-5|mute, brightness +5|-5, spawn <command>\n\
                      #\n\
                      # More wallpapers: crywm --wallpapers <pack> (see crywm --wallpapers)\n\n";
        std::fs::write(&path, format!("{header}{body}"))?;
        Ok(path)
    }
}

/// Parse "#rrggbb" / "#rrggbbaa" into linear-ish RGBA floats.
pub fn parse_color(s: &str) -> [f32; 4] {
    let h = s.trim().trim_start_matches('#');
    let p = |i: usize| u8::from_str_radix(h.get(i..i + 2).unwrap_or("ff"), 16).unwrap_or(255) as f32 / 255.0;
    match h.len() {
        6 => [p(0), p(2), p(4), 1.0],
        8 => [p(0), p(2), p(4), p(6)],
        _ => [1.0, 0.0, 1.0, 1.0],
    }
}
