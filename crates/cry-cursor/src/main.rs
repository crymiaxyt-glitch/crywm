//! cry-cursor — cursor themes for crywm.
//!
//!   cry-cursor                  open the picker (crywm-setup's Cursor page)
//!   cry-cursor list             installed themes (* = current)
//!   cry-cursor packs            packs you can download
//!   cry-cursor install <id|all> download + install packs from GitHub
//!   cry-cursor set <theme> [size]   use a theme (crywm switches live)

use cry_common::{config::Config, cursors};

fn setup_bin() -> std::path::PathBuf {
    std::env::current_exe()
        .ok()
        .map(|p| p.with_file_name("crywm-setup"))
        .filter(|p| p.is_file())
        .unwrap_or_else(|| "crywm-setup".into())
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cfg = Config::load().unwrap_or_default();
    match args.first().map(String::as_str) {
        None | Some("gui") => {
            let err = std::process::Command::new(setup_bin()).args(["--page", "cursor"]).status();
            if let Err(e) = err {
                eprintln!("could not open crywm-setup: {e}");
                std::process::exit(1);
            }
        }
        Some("list") => {
            for (name, dir) in cursors::installed() {
                let mark = if name == cfg.input.cursor_theme { "*" } else { " " };
                println!("{mark} {name:<34} {}", dir.display());
            }
        }
        Some("packs") => {
            let inst = cursors::installed();
            for p in cursors::PACKS {
                let have = if cursors::pack_installed(p, &inst) { "installed" } else { "" };
                println!("{:<24} {:<26} {:<30} {have}", p.id, p.name, p.desc);
            }
        }
        Some("install") => {
            let want: Vec<&cursors::Pack> = match args.get(1).map(String::as_str) {
                Some("all") => cursors::PACKS.iter().collect(),
                Some(id) => cursors::PACKS.iter().filter(|p| p.id == id).collect(),
                None => {
                    eprintln!("usage: cry-cursor install <id|all>   (see: cry-cursor packs)");
                    std::process::exit(2);
                }
            };
            if want.is_empty() {
                eprintln!("unknown pack (see: cry-cursor packs)");
                std::process::exit(2);
            }
            let mut failed = 0;
            for p in want {
                print!("{:<26} ", p.name);
                use std::io::Write;
                let _ = std::io::stdout().flush();
                match cursors::install(p) {
                    Ok(names) => println!("ok  → {}", names.join(", ")),
                    Err(e) => {
                        failed += 1;
                        println!("failed: {e}");
                    }
                }
            }
            if failed > 0 {
                std::process::exit(1);
            }
        }
        Some("set") => {
            let Some(name) = args.get(1) else {
                eprintln!("usage: cry-cursor set <theme> [size]");
                std::process::exit(2);
            };
            if !cursors::installed().iter().any(|(n, _)| n == name) {
                eprintln!("'{name}' is not installed (see: cry-cursor list)");
                std::process::exit(1);
            }
            let mut cfg = cfg;
            cfg.input.cursor_theme = name.clone();
            if let Some(s) = args.get(2).and_then(|s| s.parse().ok()) {
                cfg.input.cursor_size = s;
            }
            cursors::set_system_default(name);
            match cfg.save() {
                Ok(_) => println!("cursor: {name} ({}px)", cfg.input.cursor_size),
                Err(e) => {
                    eprintln!("could not save config: {e}");
                    std::process::exit(1);
                }
            }
        }
        _ => {
            println!("cry-cursor [list | packs | install <id|all> | set <theme> [size]]");
        }
    }
}
