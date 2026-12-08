//! weep — the crywm web browser. Chromium (via CEF) draws pages off-screen,
//! weep shows them in its own egui window: tabs, address bar, shield, menus.

mod block;
mod draw;
mod engine;
mod paste;
mod icons;
mod keys;
mod mem;
mod pages;
mod privacy;
mod settings;
mod store;
mod ui;
mod wizard;

use cef::{args::Args, *};

pub const CHROMIUM: &str = "158";

/// ~/.local/share/weep: profile, session, shortcuts, per-site settings.
pub fn data_dir() -> std::path::PathBuf {
    let base = std::env::var_os("XDG_DATA_HOME")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".local/share"));
    let d = std::env::var_os("WEEP_PROFILE").map(std::path::PathBuf::from).unwrap_or_else(|| base.join("weep"));
    let _ = std::fs::create_dir_all(&d);
    d
}

/// Where Chromium's resources are: <prefix>/lib/weep when installed, else the dev download.
fn cef_dir() -> String {
    let exe = std::env::current_exe().ok().and_then(|e| e.canonicalize().ok());
    if let Some(d) = exe.as_ref().and_then(|e| e.parent()).map(|b| b.join("../lib/weep")) {
        if d.join("icudtl.dat").exists() {
            return d.canonicalize().unwrap_or(d).to_string_lossy().into_owned();
        }
    }
    env!("WEEP_DEV_CEF").to_string()
}

fn main() {
    let _ = api_hash(sys::CEF_API_VERSION_LAST, 0);
    let args = Args::new();
    let mut app = engine::WeepApp::new();
    // Chromium's helper processes (renderer, GPU, network…) are this same binary
    let ret = execute_process(Some(args.as_main_args()), Some(&mut app), std::ptr::null_mut());
    if ret >= 0 {
        std::process::exit(ret);
    }

    let argv: Vec<String> = std::env::args().skip(1).collect();
    if argv.iter().any(|a| a == "-h" || a == "--help") {
        println!("weep [URL or search…]          open the browser (a running weep gets new tabs)");
        println!("weep :settings                 open a weep page (:history, :bookmarks, :downloads, :about)");
        println!("weep --private [URL…]          open in a private tab (nothing is kept)");
        println!("weep --mem-test URL [URL…]     load pages without a window, print RAM use");
        println!();
        println!("WEEP_WIZARD=1     show the setup wizard again      WEEP_MEM_AT=secs  print RAM use of the window");
        return;
    }
    let mem_test = argv.iter().any(|a| a == "--mem-test");
    let private = argv.iter().any(|a| a == "--private");
    let urls: Vec<String> = argv.into_iter().filter(|a| !a.starts_with("--")).collect();

    let profile = if mem_test && std::env::var_os("WEEP_PROFILE").is_some() {
        data_dir().join("profile")
    } else if mem_test {
        std::env::temp_dir().join(format!("weep-memtest-{}", std::process::id()))
    } else {
        data_dir().join("profile")
    };
    let profile = profile.to_string_lossy().into_owned();
    // restarted by weep itself: wait until the old weep is gone, or the
    // single-instance check would hand our tabs to it
    if let Some(pid) = std::env::var("WEEP_WAIT_PID").ok().filter(|p| p.chars().all(|c| c.is_ascii_digit())) {
        std::env::remove_var("WEEP_WAIT_PID");
        let until = std::time::Instant::now() + std::time::Duration::from_secs(15);
        while std::path::Path::new(&format!("/proc/{pid}")).exists() && std::time::Instant::now() < until {
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }
    // "delete browsing data" can't drop Chromium's storage while it runs: do it now
    if !mem_test {
        let all = data_dir().join("clear-all");
        let some = data_dir().join("clear-cache");
        if all.exists() {
            // clear on exit: the whole Chromium profile (weep's settings live outside it)
            let _ = std::fs::remove_dir_all(&profile);
            let _ = std::fs::remove_file(&all);
            let _ = std::fs::remove_file(&some);
        } else if some.exists() {
            let p = std::path::Path::new(&profile);
            for d in ["Cache", "Code Cache", "GPUCache", "DawnGraphiteCache", "DawnWebGPUCache", "Local Storage", "Session Storage", "IndexedDB", "Service Worker", "WebStorage", "blob_storage", "File System", "shared_proto_db"] {
                let _ = std::fs::remove_dir_all(p.join("default").join(d));
                let _ = std::fs::remove_dir_all(p.join(d));
            }
            let _ = std::fs::remove_file(&some);
        }
    }
    let cef_dir = cef_dir();
    let settings = Settings {
        resources_dir_path: cef_dir.as_str().into(),
        locales_dir_path: format!("{cef_dir}/locales").as_str().into(),
        no_sandbox: 1,
        windowless_rendering_enabled: 1,
        external_message_pump: 1,
        root_cache_path: profile.as_str().into(),
        cache_path: format!("{profile}/default").as_str().into(),
        persist_session_cookies: 1,
        accept_language_list: "en-US,en".into(),
        log_severity: LogSeverity::ERROR,
        background_color: 0xff16161a,
        ..Default::default()
    };
    // returns 0 when weep is already running: our URLs went to it as new tabs
    if initialize(Some(args.as_main_args()), Some(&settings), Some(&mut app), std::ptr::null_mut()) != 1 {
        return;
    }

    if mem_test {
        mem::run(&urls);
        shutdown();
        if std::env::var_os("WEEP_PROFILE").is_none() {
            let _ = std::fs::remove_dir_all(&profile);
        }
        return;
    }

    block::start();
    let icon = image::load_from_memory(include_bytes!("../../../assets/weep-256.png")).ok().map(|i| {
        let i = i.to_rgba8();
        egui::IconData { width: i.width(), height: i.height(), rgba: i.into_raw() }
    });
    let mut vp = egui::ViewportBuilder::default().with_title("weep").with_app_id("weep").with_inner_size([1280.0, 820.0]).with_min_inner_size([420.0, 300.0]);
    if let Some(i) = icon {
        vp = vp.with_icon(i);
    }
    let opts = eframe::NativeOptions { viewport: vp, ..Default::default() };
    if let Err(e) = eframe::run_native("weep", opts, Box::new(|cc| Ok(Box::new(ui::Weep::new(cc, urls, private))))) {
        eprintln!("weep: {e}");
    }
    shutdown();
    // memory mode changed: start again (tabs come back from the session)
    if ui::RESTART.load(std::sync::atomic::Ordering::Relaxed) {
        if let Ok(exe) = std::env::current_exe() {
            let _ = std::process::Command::new(exe).env("WEEP_WAIT_PID", std::process::id().to_string()).spawn();
        }
    }
}
