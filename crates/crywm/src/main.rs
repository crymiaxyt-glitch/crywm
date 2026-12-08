//! crywm — a fast, beautiful tiling Wayland compositor.

mod capture;
mod gesture;
mod update;
mod screencopy;
mod components;
mod config;
mod handlers;
mod ipc;
mod headless;
mod input;
mod lock;
mod render;
mod state;
mod tutorial;
mod udev;
mod wallpaper;
mod winit;
mod xwayland;


use smithay::reexports::{calloop::EventLoop, wayland_server::Display};

use crate::{config::Config, state::CryState};

const HELP: &str = "\
crywm — a fast, beautiful Wayland window manager

usage: crywm [option]

  (none)        start crywm (runs the setup tutorial first if there is no config)
  --setup       open the setup wizard (inside crywm; starts crywm if needed)
  --settings    open Settings (same as running crywm-setup)
  --setup-cli   the 10-step setup in the terminal instead
  --check       validate ~/.config/crywm/config and exit
  --update      install the newest crywm release from github
  --update-check  say how many releases behind you are
  --wallpapers [pack ...]   download wallpapers from github (no pack = list them)
  --nested      force running in a window inside your current desktop
  --tty         force running on the real hardware (from a TTY)
  --headless WxH  run on a virtual monitor with no display (testing/remote)
  --version     print version
  --help        this text

Logs: on a TTY they go to ~/.local/state/crywm/crywm.log
      set RUST_LOG=crywm=debug for more detail.
";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let has = |f: &str| args.iter().any(|a| a == f);

    if has("--help") || has("-h") {
        print!("{HELP}");
        return;
    }
    if has("--version") || has("-V") {
        println!("crywm {}", env!("CARGO_PKG_VERSION"));
        return;
    }
    if has("--setup-cli") {
        if let Err(e) = tutorial::run() {
            eprintln!("setup failed: {e}");
            std::process::exit(1);
        }
        return;
    }
    if has("--update") {
        std::process::exit(update::update());
    }
    if has("--update-check") {
        std::process::exit(update::print_status());
    }
    if has("--check") {
        match Config::load() {
            Ok(c) => {
                let n = input::parse_binds(&c).len();
                let probs = c.problems();
                for p in &probs {
                    eprintln!("! {p}");
                }
                println!("✓ {} is valid ({n} key bindings)", config::config_path().display());
            }
            Err(e) => {
                eprintln!("✗ {e}");
                std::process::exit(1);
            }
        }
        return;
    }

    if let Some(i) = args.iter().position(|a| a == "--wallpapers") {
        let packs: Vec<String> = args[i + 1..].iter().filter(|a| !a.starts_with('-')).cloned().collect();
        if packs.is_empty() {
            println!("wallpaper packs from github.com/{}:\n", wallpaper::REPO);
            for (p, d) in wallpaper::PACKS {
                println!("  {p:<14} {d}");
            }
            println!("\nusage: crywm --wallpapers outrun mountain   (any folder name of that repo works)");
            println!("saved to {}", wallpaper::wall_dir().display());
            return;
        }
        match wallpaper::download(&packs, 12) {
            Ok(n) => println!("✓ {n} new wallpapers in {} — press mod+w in crywm to cycle", wallpaper::wall_dir().display()),
            Err(e) => {
                eprintln!("✗ {e}");
                std::process::exit(1);
            }
        }
        return;
    }

    let nested = if has("--nested") {
        true
    } else if has("--tty") {
        false
    } else {
        std::env::var_os("WAYLAND_DISPLAY").is_some() || std::env::var_os("DISPLAY").is_some()
    };

    // On a TTY the console is hidden behind crywm, so log to a file.
    let filter = tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "crywm=info,smithay=warn".into());
    let log_file = (!nested).then(log_path).and_then(|p| {
        std::fs::create_dir_all(p.parent()?).ok()?;
        let f = std::fs::File::create(&p).ok()?;
        eprintln!("crywm: logging to {}", p.display());
        Some(f)
    });
    match log_file {
        Some(f) => tracing_subscriber::fmt()
            .with_env_filter(filter)
            .with_target(false)
            .with_ansi(false)
            .with_writer(std::sync::Mutex::new(f))
            .init(),
        None => tracing_subscriber::fmt().with_env_filter(filter).with_target(false).init(),
    }
    std::panic::set_hook(Box::new(|info| {
        tracing::error!("PANIC: {info}");
        eprintln!("crywm panicked: {info}");
    }));

    // `crywm --settings`: just the app (needs a running crywm)
    if has("--settings") {
        if let Err(e) = std::process::Command::new(setup_bin()).spawn() {
            eprintln!("could not start crywm-setup: {e}");
            std::process::exit(1);
        }
        return;
    }

    // `crywm --setup` from inside crywm: just open the app
    let want_setup = has("--setup");
    if want_setup && std::env::var("XDG_CURRENT_DESKTOP").is_ok_and(|d| d.split(':').any(|x| x == "crywm")) && std::env::var_os("WAYLAND_DISPLAY").is_some() {
        let err = std::process::Command::new(setup_bin()).arg("--wizard").spawn().err();
        if let Some(e) = err {
            eprintln!("could not start crywm-setup: {e}");
            std::process::exit(1);
        }
        return;
    }

    // first run → defaults + the setup app opens inside crywm
    let mut open_setup = want_setup;
    let cfg = match Config::load() {
        Ok(c) => c,
        Err(_) if !config::config_path().exists() => {
            tracing::info!("first run: writing defaults to {}", config::config_path().display());
            let c = Config::default();
            let _ = c.save();
            open_setup = true;
            c
        }
        Err(e) => {
            tracing::error!("{e}");
            tracing::error!("using built-in defaults until the config is fixed");
            Config::default()
        }
    };

    let headless = args.iter().position(|a| a == "--headless").map(|i| {
        // "1600x900" or several monitors: "1600x900,1280x1024"
        let sizes: Vec<(i32, i32)> = args
            .get(i + 1)
            .map(|s| {
                s.split(',')
                    .filter_map(|m| m.split_once('x'))
                    .filter_map(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?)))
                    .collect()
            })
            .unwrap_or_default();
        if sizes.is_empty() { vec![(1920, 1080)] } else { sizes }
    });
    if let Err(e) = run(cfg, nested, headless, open_setup) {
        tracing::error!("crywm failed: {e}");
        std::process::exit(1);
    }
}

fn log_path() -> std::path::PathBuf {
    let base = std::env::var_os("XDG_STATE_HOME")
        .map(std::path::PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| std::path::PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".local/state"));
    base.join("crywm/crywm.log")
}

/// crywm-setup lives next to the crywm binary (or on PATH).
fn setup_bin() -> std::path::PathBuf {
    std::env::current_exe()
        .ok()
        .map(|p| p.with_file_name("crywm-setup"))
        .filter(|p| p.is_file())
        .unwrap_or_else(|| "crywm-setup".into())
}

fn run(cfg: Config, nested: bool, headless: Option<Vec<(i32, i32)>>, open_setup: bool) -> Result<(), Box<dyn std::error::Error>> {
    let is_headless = headless.is_some();
    let mut event_loop: EventLoop<'static, CryState> = EventLoop::try_new()?;
    let display: Display<CryState> = Display::new()?;
    let autostart = cfg.general.autostart.clone();
    let mut state = CryState::new(display, event_loop.handle(), event_loop.get_signal(), cfg);
    // a crywm started inside another one inherits its CRYWM_SOCK: point it at
    // our own socket right away, so the wallpaper note and anything run during
    // start-up talk to this crywm, not the outer one
    {
        let dir = std::env::var_os("XDG_RUNTIME_DIR").map(std::path::PathBuf::from).unwrap_or_else(std::env::temp_dir);
        std::env::set_var(cry_common::ipc::ENV, dir.join(format!("crywm-{}.sock", state.socket.to_string_lossy())));
    }

    if let Some(sizes) = headless {
        tracing::info!("starting headless backend {sizes:?}");
        headless::init(&mut event_loop, &mut state, &sizes)?;
    } else if nested {
        tracing::info!("starting nested (winit) backend");
        winit::init(&mut event_loop, &mut state)?;
    } else {
        tracing::info!("starting TTY (DRM/KMS) backend");
        udev::init(&mut event_loop, &mut state)?;
    }

    // environment for everything we launch
    std::env::set_var("WAYLAND_DISPLAY", &state.socket);
    std::env::remove_var("DISPLAY");
    // ":wlroots" lets xdg-desktop-portal pick the wlroots portal config
    // (xdg-desktop-portal-wlr for screen sharing) without crywm shipping one
    std::env::set_var("XDG_CURRENT_DESKTOP", "crywm:wlroots");
    std::env::set_var("XDG_SESSION_DESKTOP", "crywm");
    std::env::set_var("XDG_SESSION_TYPE", "wayland");
    std::env::set_var("MOZ_ENABLE_WAYLAND", "1");
    std::env::set_var("QT_QPA_PLATFORM", "wayland;xcb");
    std::env::set_var("SDL_VIDEODRIVER", "wayland");
    std::env::set_var("_JAVA_AWT_WM_NONREPARENTING", "1");
    set_cursor_env(&state.cfg);
    ensure_session_bus();
    if !is_headless {
        // D-Bus-activated services (the screen-sharing portal) must know our display
        export_dbus_env(&["WAYLAND_DISPLAY", "XDG_CURRENT_DESKTOP", "XDG_SESSION_DESKTOP", "XDG_SESSION_TYPE"]);
        if state.cfg.general.start_audio && std::env::var_os("CRYWM_NO_AUDIO").is_none() {
            start_audio();
        }
    }
    match ipc::init(&event_loop.handle(), &state.socket.to_string_lossy()) {
        Ok(p) => {
            tracing::info!("ipc socket: {}", p.display());
            std::env::set_var(cry_common::ipc::ENV, &p);
            state.ipc.path = Some(p);
        }
        Err(e) => tracing::warn!("ipc socket failed: {e}"),
    }
    tracing::info!("crywm listening on WAYLAND_DISPLAY={}", state.socket.to_string_lossy());

    if let Ok(spec) = std::env::var("CRYWM_SHOT_AT") {
        if let Some((secs, path)) = spec.split_once(':') {
            let secs: u64 = secs.parse().unwrap_or(3);
            let path = std::path::PathBuf::from(path);
            event_loop.handle().insert_source(
                smithay::reexports::calloop::timer::Timer::from_duration(std::time::Duration::from_secs(secs)),
                move |_, _, st| {
                    st.pending_shot = Some(path.clone());
                    st.request_redraw();
                    smithay::reexports::calloop::timer::TimeoutAction::Drop
                },
            )?;
        }
    }
    // X11 apps; components and autostart wait for it (≤3 s) so they get DISPLAY
    xwayland::start(&mut state, &event_loop.handle());
    state.components.hold = state.xwayland_starting;
    state.components.sync(&state.cfg);
    event_loop.handle().insert_source(
        smithay::reexports::calloop::timer::Timer::from_duration(std::time::Duration::from_secs(2)),
        |_, _, st| {
            let cfg = st.cfg.clone();
            st.components.sync(&cfg);
            smithay::reexports::calloop::timer::TimeoutAction::ToDuration(std::time::Duration::from_secs(2))
        },
    )?;
    state.pending_autostart = Some(autostart);
    if state.xwayland_starting {
        event_loop.handle().insert_source(smithay::reexports::calloop::timer::Timer::from_duration(std::time::Duration::from_secs(3)), |_, _, st| {
            st.run_autostart();
            smithay::reexports::calloop::timer::TimeoutAction::Drop
        })?;
    } else {
        state.run_autostart();
    }
    if open_setup {
        state.spawn(&format!("{} --wizard", setup_bin().to_string_lossy()));
    }
    state.request_redraw();

    state.update_night();
    state.start_night_timer();
    if !is_headless || std::env::var_os("CRYWM_UPDATE_DELAY").is_some() {
        update::start_checker();
    }

    // flush replies to clients on every loop iteration, not just after frames
    event_loop.run(None, &mut state, |state| {
        state.ipc_tick();
        state.lock_after_dispatch();
        // (not while the lock screen or a launcher / password field has the keyboard)
        if std::mem::take(&mut state.refocus) && state.locked.is_none() && state.layer_focus.is_none() {
            let f = state.focused_window();
            let kb = state.seat.get_keyboard().unwrap();
            kb.set_focus(state, None, smithay::utils::SERIAL_COUNTER.next_serial());
            state.focus(f);
        }
        let _ = state.dh.flush_clients();
    })?;
    state.components.stop_all();
    state.reset_night();
    // the X server goes with us
    drop(state.xwm.take());
    Ok(())
}

/// Apps that draw their own cursor read these.
pub fn set_cursor_env(cfg: &Config) {
    std::env::set_var("XCURSOR_THEME", &cfg.input.cursor_theme);
    std::env::set_var("XCURSOR_SIZE", cfg.input.cursor_size.to_string());
}

/// Notifications need a D-Bus session bus. From a bare TTY there may be none.
/// Start PipeWire (+ its PulseAudio server and WirePlumber) if no sound server
/// runs: desktops do this from /etc/xdg/autostart, which crywm doesn't read.
/// Needed for sound and for screen sharing.
fn start_audio() {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR").map(std::path::PathBuf::from);
    if runtime.as_ref().is_some_and(|r| r.join("pipewire-0").exists()) {
        return;
    }
    let running = |name: &str| {
        std::fs::read_dir("/proc").into_iter().flatten().flatten().any(|e| {
            std::fs::read_to_string(e.path().join("comm")).is_ok_and(|c| c.trim() == name)
                && std::fs::metadata(e.path()).is_ok_and(|m| std::os::unix::fs::MetadataExt::uid(&m) == my_uid())
        })
    };
    if running("pipewire") || running("pulseaudio") || running("wireplumber") {
        return;
    }
    let quiet = |c: &mut std::process::Command| {
        c.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
    };
    if cry_common::sys::on_path("gentoo-pipewire-launcher") {
        let mut c = std::process::Command::new("gentoo-pipewire-launcher");
        quiet(&mut c);
        match c.spawn() {
            Ok(_) => tracing::info!("started PipeWire (gentoo-pipewire-launcher)"),
            Err(e) => tracing::warn!("couldn't start PipeWire: {e}"),
        }
        return;
    }
    if !cry_common::sys::on_path("pipewire") {
        return;
    }
    std::thread::spawn(move || {
        let run = |args: &[&str]| {
            let mut c = std::process::Command::new(args[0]);
            c.args(&args[1..]);
            quiet(&mut c);
            c.spawn().map_err(|e| tracing::warn!("couldn't start {}: {e}", args[0])).ok()
        };
        run(&["pipewire"]);
        run(&["pipewire", "-c", "pipewire-pulse.conf"]);
        std::thread::sleep(std::time::Duration::from_secs(1));
        if cry_common::sys::on_path("wireplumber") {
            run(&["wireplumber"]);
        }
        tracing::info!("started PipeWire");
    });
}

fn my_uid() -> u32 {
    std::fs::metadata("/proc/self").map(|m| std::os::unix::fs::MetadataExt::uid(&m)).unwrap_or(0)
}

/// Copy variables into the D-Bus activation environment (works without systemd).
pub fn export_dbus_env(vars: &[&str]) {
    let vars: Vec<String> = vars.iter().filter(|v| v.contains('=') || std::env::var_os(v).is_some()).map(|v| v.to_string()).collect();
    if vars.is_empty() || !cry_common::sys::on_path("dbus-update-activation-environment") {
        return;
    }
    std::thread::spawn(move || {
        match std::process::Command::new("dbus-update-activation-environment").args(&vars).status() {
            Ok(s) if s.success() => tracing::info!("D-Bus activation environment: {}", vars.join(" ")),
            r => tracing::warn!("dbus-update-activation-environment failed: {r:?}"),
        }
    });
}

fn ensure_session_bus() {
    if std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_some() {
        return;
    }
    let out = std::process::Command::new("dbus-daemon").args(["--session", "--fork", "--print-address"]).output();
    match out {
        Ok(o) if o.status.success() => {
            let addr = String::from_utf8_lossy(&o.stdout).trim().to_string();
            tracing::info!("started a D-Bus session bus: {addr}");
            std::env::set_var("DBUS_SESSION_BUS_ADDRESS", addr);
        }
        _ => tracing::warn!("no D-Bus session bus (notifications will not work); install dbus or start crywm with dbus-run-session"),
    }
}
