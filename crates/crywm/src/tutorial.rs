//! The 10-step first-run tutorial. Plain line-based prompts (works over SSH,
//! in a TTY and with piped input), dressed up with truecolor ANSI.

use crate::config::{Config, THEMES};
use std::io::{self, BufRead, Write};

const R: &str = "\x1b[0m";
const B: &str = "\x1b[1m";
const DIM: &str = "\x1b[2m";
const STEPS: usize = 10;

fn fg(hex: &str) -> String {
    let c = crate::config::parse_color(hex);
    format!("\x1b[38;2;{};{};{}m", (c[0] * 255.0) as u8, (c[1] * 255.0) as u8, (c[2] * 255.0) as u8)
}
fn bgc(hex: &str) -> String {
    let c = crate::config::parse_color(hex);
    format!("\x1b[48;2;{};{};{}m", (c[0] * 255.0) as u8, (c[1] * 255.0) as u8, (c[2] * 255.0) as u8)
}

struct Wizard<'a> {
    input: Box<dyn BufRead + 'a>,
    accent: String,
    eof: bool,
}

impl Wizard<'_> {
    fn line(&mut self) -> String {
        let _ = io::stdout().flush();
        let mut s = String::new();
        match self.input.read_line(&mut s) {
            Ok(0) | Err(_) => {
                self.eof = true;
                println!();
                String::new()
            }
            Ok(_) => s.trim().to_string(),
        }
    }

    fn header(&self, step: usize, title: &str, blurb: &str) {
        let a = &self.accent;
        let done = "━".repeat(step * 3);
        let todo = "─".repeat((STEPS - step) * 3);
        println!();
        println!("  {a}{done}{R}{DIM}{todo}{R}  {DIM}step{R} {B}{step}{R}{DIM}/{STEPS}{R}");
        println!("  {a}{B}❯ {title}{R}");
        for l in blurb.lines() {
            println!("    {DIM}{l}{R}");
        }
    }

    /// Numbered choice; returns index. `default` is 0-based.
    fn choose(&mut self, options: &[String], default: usize) -> usize {
        let a = self.accent.clone();
        for (i, o) in options.iter().enumerate() {
            let mark = if i == default { format!("{a}●{R}") } else { format!("{DIM}○{R}") };
            println!("    {mark} {B}{}{R}  {o}", i + 1);
        }
        loop {
            print!("    {a}›{R} choose {DIM}[{}]{R}: ", default + 1);
            let s = self.line();
            if s.is_empty() {
                return default;
            }
            match s.parse::<usize>() {
                Ok(n) if n >= 1 && n <= options.len() => return n - 1,
                _ => println!("    {}✗ pick a number 1-{}{R}", fg("#ff6b6b"), options.len()),
            }
            if self.eof {
                return default;
            }
        }
    }

    fn text(&mut self, prompt: &str, default: &str) -> String {
        let a = &self.accent;
        print!("    {a}›{R} {prompt} {DIM}[{default}]{R}: ");
        let s = self.line();
        if s.is_empty() { default.to_string() } else { s }
    }

    fn number(&mut self, prompt: &str, default: i32, lo: i32, hi: i32) -> i32 {
        loop {
            let s = self.text(prompt, &default.to_string());
            match s.parse::<i32>() {
                Ok(n) if (lo..=hi).contains(&n) => return n,
                _ => println!("    {}✗ enter a number {lo}-{hi}{R}", fg("#ff6b6b")),
            }
            if self.eof {
                return default;
            }
        }
    }

    fn yes(&mut self, prompt: &str, default: bool) -> bool {
        let d = if default { "Y/n" } else { "y/N" };
        let s = self.text(prompt, d);
        match s.to_lowercase().as_str() {
            "y" | "yes" => true,
            "n" | "no" => false,
            _ => default,
        }
    }
}

fn which(cmd: &str) -> bool {
    std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).any(|d| d.join(cmd).is_file()))
        .unwrap_or(false)
}

fn detect(cands: &[(&str, &str)]) -> Vec<(String, String)> {
    cands
        .iter()
        .filter(|(bin, _)| which(bin))
        .map(|(b, c)| (b.to_string(), c.to_string()))
        .collect()
}

fn logo(accent: &str) {
    let a = fg(accent);
    println!();
    println!("  {a}{B}  ▄▄▄ ▄▄▄  ▄   ▄ ▄   ▄ ▄▄ ▄▄  {R}");
    println!("  {a}{B} █    █▄▄▀ ▀▄▄▄▀ █ ▄ █ █ ▀ █  {R}");
    println!("  {a}{B} ▀▀▀▀ ▀  ▀   ▀   ▀▀ ▀▀ ▀   ▀  {R}  {DIM}a fast, pretty wayland wm{R}");
}

pub fn run() -> io::Result<Config> {
    let stdin = io::stdin();
    let mut w = Wizard { input: Box::new(stdin.lock()), accent: fg(THEMES[0].active), eof: false };
    let mut c = Config::default();

    logo(THEMES[0].active);
    println!();
    println!("  Welcome! This 10-step tour sets up crywm the way {B}you{R} like it.");
    println!("  {DIM}Press Enter to accept the highlighted default. Everything ends up in{R}");
    println!("  {DIM}{}{R}", crate::config::config_path().display());

    // 1 ── mod key
    w.header(1, "Your modifier key", "Every crywm shortcut starts with this key (written `mod`).\nTip: if you test crywm inside another desktop, Alt avoids clashes.");
    let m = w.choose(&["Super  (the Windows/⌘ key)".into(), "Alt".into()], 0);
    c.general.modkey = ["super", "alt"][m].into();
    let mk = if m == 0 { "Super" } else { "Alt" };

    println!();
    println!("    {}{B}your desktop{R}", w.accent);
    let presets = cry_common::desktop::PRESETS;
    let opts: Vec<String> = presets.iter().map(|(_, name, desc)| format!("{name:<13}{DIM}{desc}{R}")).collect();
    let d = w.choose(&opts, 0);
    cry_common::desktop::apply_preset(&mut c, presets[d].0);

    // 2 ── layout
    w.header(2, "How should windows be arranged?", "You can switch any time with mod+t / mod+m / mod+Tab.");
    let l = w.choose(
        &[
            "Tile     big master window on the left, the rest stacked right".into(),
            "Monocle  one fullscreen-ish window at a time".into(),
            "Float    classic free-moving windows (mod+drag to move)".into(),
        ],
        0,
    );
    c.general.layout = ["tile", "monocle", "float"][l].into();

    // 3 ── theme
    w.header(3, "Theme & wallpaper", "Colors for borders and the focus glow, plus a real wallpaper.");
    let opts: Vec<String> = THEMES
        .iter()
        .map(|t| {
            format!(
                "{:<28}  {}  {}  {}  {R}",
                t.name,
                format!("{}    {R}", bgc(t.active)),
                format!("{}    {R}", bgc(t.inactive)),
                format!("{}  {R}{}  {R}", bgc(t.bg), bgc(t.bg2)),
            )
        })
        .collect();
    let t = &THEMES[w.choose(&opts, 0)];
    c.look.theme = t.id.into();
    c.look.active = t.active.into();
    c.look.inactive = t.inactive.into();
    c.look.background = t.bg.into();
    c.look.background2 = t.bg2.into();
    c.look.active_gradient = t.accent2.into();
    w.accent = fg(t.active);

    let a = w.accent.clone();
    println!();
    println!("    {a}{B}wallpapers{R} {DIM}— real images from github.com/{}{R}", crate::wallpaper::REPO);
    let packs = crate::wallpaper::PACKS;
    for (i, (p, d)) in packs.iter().enumerate() {
        print!("    {B}{:>2}{R} {p:<13}{DIM}{d:<22}{R}", i + 1);
        if i % 2 == 1 {
            println!();
        }
    }
    println!();
    let suggest = match t.id {
        "crimson" => "6",
        "mocha" | "rose" => "4",
        "tokyo" => "5",
        "gruvbox" => "14",
        "nord" => "13",
        "mono" => "16",
        _ => "2",
    };
    let pick = w.text("download packs (e.g. 6,2 — 0 = none)", suggest);
    let chosen: Vec<String> = pick
        .split([',', ' '])
        .filter_map(|s| s.trim().parse::<usize>().ok())
        .filter(|n| (1..=packs.len()).contains(n))
        .map(|n| packs[n - 1].0.to_string())
        .collect();
    if !chosen.is_empty() && !w.eof {
        println!("    {DIM}downloading 12 images per pack…{R}");
        match crate::wallpaper::download(&chosen, 12) {
            Ok(_) => println!("    {a}✓{R} saved to {}", crate::wallpaper::wall_dir().display()),
            Err(e) => println!("    {}✗ {e}{R} {DIM}(retry later: crywm --wallpapers {}){R}", fg("#ff6b6b"), chosen.join(" ")),
        }
        c.look.wallpaper_minutes = w.number("change wallpaper every N minutes (0 = never)", 0, 0, 1440) as u64;
    }

    // 4 ── gaps
    w.header(4, "Gaps between windows", "0 = edge to edge, 8-14 feels airy.");
    c.look.gaps = w.number("gap size in px", 10, 0, 64);

    // 5 ── borders & corners
    w.header(5, "Borders & corners", "The focused window glows in your accent color.");
    c.look.border = w.number("border width in px", 2, 0, 12);
    c.look.radius = w.number("corner roundness in px", 10, 0, 32);
    c.look.shadows = w.yes("soft drop shadows?", true);

    // 6 ── terminal
    w.header(6, "Your terminal", &format!("Opened with {mk}+Enter."));
    let found = detect(&[
        ("tearminal", "tearminal"), ("foot", "foot"), ("kitty", "kitty"), ("alacritty", "alacritty"), ("wezterm", "wezterm"),
        ("ghostty", "ghostty"), ("konsole", "konsole"), ("gnome-terminal", "gnome-terminal"),
    ]);
    c.general.terminal = pick_cmd(&mut w, found, "foot");

    // 7 ── launcher
    w.header(7, "Your app launcher", &format!("Opened with {mk}+d."));
    let found = detect(&[
        ("fuzzel", "fuzzel"), ("wofi", "wofi --show drun"), ("rofi", "rofi -show drun"),
        ("tofi-drun", "tofi-drun --drun-launch=true"), ("bemenu-run", "bemenu-run"), ("anyrun", "anyrun"),
    ]);
    c.general.launcher = pick_cmd(&mut w, found, "fuzzel");

    // 8 ── keyboard
    w.header(8, "Keyboard layout", "XKB names: us, de, fr, gb, cz, ru, us,ru ... options e.g. caps:escape");
    c.input.kb_layout = w.text("layout", "us");
    let v = w.text("variant (blank = none)", "-");
    c.input.kb_variant = if v == "-" { String::new() } else { v };
    let o = w.text("options (blank = none)", "-");
    c.input.kb_options = if o == "-" { String::new() } else { o };

    // 9 ── feel
    w.header(9, "Feel", "Smooth window motion and how focus behaves.");
    c.look.animations = w.yes("smooth animations?", true);
    if c.look.animations {
        let s = w.choose(&["Snappy  (120ms)".into(), "Smooth  (180ms)".into(), "Dreamy  (280ms)".into()], 1);
        c.look.anim_ms = [120, 180, 280][s];
    }
    c.general.focus_follows_mouse = w.yes("focus follows the mouse?", true);

    // 10 ── autostart
    w.header(10, "Autostart", "Programs started with crywm, comma separated.\ne.g.  waybar, mako, swaybg -i ~/Pictures/wall.png");
    let found: Vec<&str> = ["waybar", "mako", "swaync", "swaybg", "hyprpaper", "nm-applet"]
        .into_iter()
        .filter(|b| which(b))
        .collect();
    if !found.is_empty() {
        println!("    {DIM}found on your system: {}{R}", found.join(", "));
    }
    let a = w.text("autostart", "-");
    c.general.autostart = if a == "-" {
        vec![]
    } else {
        a.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect()
    };

    // summary
    let a = w.accent.clone();
    println!();
    println!("  {a}━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━{R}  {B}all set!{R}");
    let row = |k: &str, v: &str| println!("    {DIM}{k:<12}{R} {v}");
    row("mod", mk);
    row("desktop", cry_common::desktop::PRESETS.iter().find(|p| p.0 == c.general.desktop).map(|p| p.1).unwrap_or("custom"));
    row("layout", &c.general.layout);
    row("theme", &format!("{}  {}    {R}", c.look.theme, bgc(&c.look.active)));
    row("gaps", &format!("{}px  border {}px  radius {}px", c.look.gaps, c.look.border, c.look.radius));
    row("terminal", &c.general.terminal);
    row("launcher", &c.general.launcher);
    row("keyboard", &c.input.kb_layout);
    row("animations", if c.look.animations { "on" } else { "off" });
    row("autostart", &if c.general.autostart.is_empty() { "—".into() } else { c.general.autostart.join(", ") });

    println!();
    println!("  {a}{B}cheat sheet{R}");
    let k = |keys: &str, what: &str| println!("    {B}{:<22}{R}{DIM}{what}{R}", keys.replace("mod", mk));
    k("mod+Enter", "terminal");
    k("mod+d", "launcher");
    k("mod+q", "close window");
    k("mod+j / mod+k", "focus next / previous");
    k("mod+shift+j / k", "move window down / up");
    k("mod+space", "make focused window the master");
    k("mod+h / mod+l", "shrink / grow master");
    k("mod+t  mod+m  mod+Tab", "tile / monocle / cycle layouts");
    k("mod+shift+space", "float / unfloat window");
    k("mod+f", "fullscreen");
    k("mod+1..9", "switch workspace");
    k("mod+shift+1..9", "send window to workspace");
    k("mod+drag  mod+rdrag", "move / resize floating windows");
    k("mod+w", "next wallpaper");
    k("mod+shift+r", "reload config");
    k("mod+shift+e", "quit crywm");

    let save = w.eof || w.yes("save this config?", true);
    if save {
        let p = c.save()?;
        println!("  {a}✓{R} saved to {B}{}{R}", p.display());
        match cry_common::desktop::preset_defaults(&c.general.desktop) {
            Ok(v) if !v.is_empty() => println!("  {a}✓{R} default apps: {}", v.join(", ")),
            Ok(_) => {}
            Err(e) => println!("  {}✗ default apps not saved: {e}{R}", fg("#ff6b6b")),
        }
    } else {
        println!("  {DIM}not saved — run `crywm --setup` again any time.{R}");
    }
    println!();
    Ok(c)
}

fn pick_cmd(w: &mut Wizard, found: Vec<(String, String)>, fallback: &str) -> String {
    let mut opts: Vec<String> = found.iter().map(|(b, c)| format!("{b:<12} {DIM}{c}{R}")).collect();
    opts.push("something else…".into());
    if found.is_empty() {
        println!("    {DIM}(none detected){R}");
    }
    let i = w.choose(&opts, 0);
    if i < found.len() {
        found[i].1.clone()
    } else {
        w.text("command", fallback)
    }
}
