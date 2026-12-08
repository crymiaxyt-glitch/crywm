//! Updates straight from GitHub: a background check that notifies through
//! cry-notify ("you're 3 updates behind"), and `crywm --update`, which pulls,
//! builds and installs in a terminal you can watch.
use crate::config::Config;
use cry_common::update::{check, count, Status};
use std::{path::{Path, PathBuf}, process::Command, time::Duration};

pub const COMMIT: &str = env!("CRYWM_COMMIT");
const BUILT_REPO: &str = env!("CRYWM_REPO");
const SRC: &str = env!("CRYWM_SRC");

fn repo(cfg: &Config) -> String {
    if cfg.updates.repo.is_empty() { BUILT_REPO.into() } else { cfg.updates.repo.clone() }
}

pub fn status(cfg: &Config) -> Result<Status, String> {
    check(&repo(cfg), &cfg.updates.branch, COMMIT)
}

/// `crywm --update-check`: one line for people and for Settings.
pub fn print_status() -> i32 {
    let cfg = Config::load().unwrap_or_default();
    match status(&cfg) {
        Ok(Status::UpToDate) => println!("up to date"),
        Ok(Status::Behind(n)) => println!("{} behind", count(n)),
        Ok(Status::Local) => println!("this build has changes that aren't on github"),
        Err(e) => {
            println!("can't check: {e}");
            return 1;
        }
    }
    0
}

/// Background thread: first check a minute after login, then every 6 hours.
/// Notifies once per new count, so dismissing it isn't followed by nagging.
pub fn start_checker() {
    if COMMIT.is_empty() {
        tracing::info!("updates: this build doesn't come from a git clone; not checking");
        return;
    }
    std::thread::spawn(|| {
        let first = std::env::var("CRYWM_UPDATE_DELAY").ok().and_then(|v| v.parse().ok()).unwrap_or(60);
        std::thread::sleep(Duration::from_secs(first));
        let mut told = 0;
        loop {
            let cfg = Config::load().unwrap_or_default();
            if cfg.updates.check {
                match status(&cfg) {
                    Ok(Status::Behind(n)) if n != told => {
                        told = n;
                        notify(&cfg, n);
                    }
                    Ok(s) => tracing::info!("updates: {s:?}"),
                    Err(e) => tracing::info!("updates: {e}"),
                }
            }
            std::thread::sleep(Duration::from_secs(6 * 3600));
        }
    });
}

fn notify(cfg: &Config, n: u32) {
    if !crate::components::available("notify") {
        tracing::info!("updates: {} behind (cry-notify is off, so no pop-up)", count(n));
        return;
    }
    let q = crate::capture::sh_quote;
    let me = std::env::current_exe().unwrap_or_else(|_| "crywm".into());
    let line = format!(
        "k=$({} send -w -a crywm -i crywm -A update='Update now' 'crywm update' {}); [ \"$k\" = update ] && exec {} -e {} --update",
        q(&crate::components::bin("notify").to_string_lossy()),
        q(&format!("you're {} behind github", count(n))),
        cfg.general.terminal,
        q(&me.to_string_lossy()),
    );
    tracing::info!("updates: {} behind, notifying", count(n));
    if let Err(e) = Command::new("sh").arg("-c").arg(line).spawn() {
        tracing::warn!("updates: {e}");
    }
}

fn run(dir: &Path, cmd: &str, args: &[&str]) -> bool {
    println!("\n\x1b[1m$ {cmd} {}\x1b[0m", args.join(" "));
    Command::new(cmd).args(args).current_dir(dir).status().is_ok_and(|s| s.success())
}

fn out(dir: &Path, cmd: &str, args: &[&str]) -> String {
    Command::new(cmd).args(args).current_dir(dir).output().map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap_or_default()
}

fn pause() {
    println!("\npress enter to close");
    let _ = std::io::stdin().read_line(&mut String::new());
}

/// `crywm --update`: pull, build, install. Meant to run in a terminal.
pub fn update() -> i32 {
    let code = update_inner();
    pause();
    code
}

fn update_inner() -> i32 {
    let cfg = Config::load().unwrap_or_default();
    let src = PathBuf::from(SRC);
    println!("crywm update\nsource: {}", src.display());
    if !src.join(".git").exists() {
        println!("\nthe source folder is gone, so there's nothing to update from.\nclone it again: git clone https://github.com/{} {}", repo(&cfg), src.display());
        return 1;
    }
    let branch = cfg.updates.branch.clone();
    if !run(&src, "git", &["fetch", "origin", &branch]) {
        println!("\ncouldn't reach github");
        return 1;
    }
    let new = out(&src, "git", &["log", "--oneline", "HEAD..FETCH_HEAD"]);
    if new.is_empty() {
        println!("\nthe source is already up to date");
    } else {
        println!("\nnew:\n{new}");
        if !out(&src, "git", &["status", "--porcelain", "--untracked-files=no"]).is_empty() {
            println!("\n(you have uncommitted changes; git keeps them unless they clash)");
        }
        if !run(&src, "git", &["merge", "--ff-only", "FETCH_HEAD"]) {
            println!("\ncouldn't update cleanly: your local commits and github's went different ways.\nsort it out in {} (git pull), then run crywm --update again", src.display());
            return 1;
        }
    }
    // where is the running crywm? straight from the source folder means
    // building that same profile and stopping there
    let exe = std::env::current_exe().ok().and_then(|p| p.canonicalize().ok()).unwrap_or_default();
    let from_src = exe.starts_with(src.join("target"));
    let debug = from_src && exe.starts_with(src.join("target/debug"));
    let args: &[&str] = if debug { &["build"] } else { &["build", "--release"] };
    if !run(&src, "cargo", args) {
        println!("\nthe build failed, your installed crywm is untouched");
        return 1;
    }
    if from_src {
        println!("\nbuilt. you run crywm straight from the source folder, so log out and back in to use it");
        return 0;
    }
    let Some(prefix) = exe.parent().and_then(|b| b.parent()) else {
        println!("\nbuilt, but couldn't tell where crywm is installed. install it with: sudo extra/install.sh /usr/local");
        return 1;
    };
    let prefix = prefix.to_string_lossy().to_string();
    let writable = Command::new("test").args(["-w", &format!("{prefix}/bin")]).status().is_ok_and(|s| s.success());
    let ok = if writable {
        run(&src, "sh", &["extra/install.sh", &prefix])
    } else {
        println!("\ninstalling to {prefix} needs your password");
        run(&src, "sudo", &["sh", "extra/install.sh", &prefix])
    };
    if !ok {
        println!("\ninstall failed");
        return 1;
    }
    println!("\n\x1b[1mdone\x1b[0m. log out and back in to use the new crywm");
    0
}
