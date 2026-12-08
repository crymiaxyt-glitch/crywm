//! Updates from GitHub releases. A background check notifies through cry-notify
//! ("crywm 0.3.0 is out · 2 releases behind"); `crywm --update` downloads the
//! release's ready-built tarball, checks its sha256 and unpacks it over the
//! install. Running straight from the source folder (a dev build) updates with
//! git pull + cargo build instead.
use crate::config::Config;
use cry_common::update::{check, count, releases, tarball_name, Release, Status};
use std::{
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
const BUILT_REPO: &str = env!("CRYWM_REPO");
const SRC: &str = env!("CRYWM_SRC");
/// the Chromium runtime weep needs, shipped separately (it rarely changes)
const RUNTIME: &str = "weep-runtime-linux.tar.gz";

fn repo(cfg: &Config) -> String {
    if cfg.updates.repo.is_empty() { BUILT_REPO.into() } else { cfg.updates.repo.clone() }
}

pub fn status(cfg: &Config) -> Result<Status, String> {
    check(&repo(cfg), VERSION)
}

fn title(r: &Release) -> String {
    r.name.clone().filter(|n| !n.trim().is_empty()).unwrap_or_else(|| format!("crywm {}", r.tag_name.trim_start_matches('v')))
}

/// `crywm --update-check`: one line for people and for Settings.
pub fn print_status() -> i32 {
    let cfg = Config::load().unwrap_or_default();
    match status(&cfg) {
        Ok(Status::UpToDate) => println!("up to date (crywm {VERSION})"),
        Ok(Status::Behind { latest, count: n }) => println!("{} is out, you're {} behind (you have {VERSION})", title(&latest), count(n)),
        Err(e) => {
            println!("can't check: {e}");
            return 1;
        }
    }
    0
}

/// Background thread: first check a minute after login, then every 6 hours.
/// One notification per new release, so dismissing it isn't followed by nagging.
pub fn start_checker() {
    std::thread::spawn(|| {
        let first = std::env::var("CRYWM_UPDATE_DELAY").ok().and_then(|v| v.parse().ok()).unwrap_or(60);
        std::thread::sleep(Duration::from_secs(first));
        let mut told = String::new();
        loop {
            let cfg = Config::load().unwrap_or_default();
            if cfg.updates.check {
                match status(&cfg) {
                    Ok(Status::Behind { latest, count: n }) if latest.tag_name != told => {
                        told = latest.tag_name.clone();
                        notify(&cfg, &latest, n);
                    }
                    Ok(Status::Behind { .. }) => {}
                    Ok(Status::UpToDate) => tracing::info!("updates: crywm {VERSION} is the newest"),
                    Err(e) => tracing::info!("updates: {e}"),
                }
            }
            std::thread::sleep(Duration::from_secs(6 * 3600));
        }
    });
}

fn notify(cfg: &Config, latest: &Release, n: u32) {
    tracing::info!("updates: {} is out ({} behind)", latest.tag_name, count(n));
    if !crate::components::available("notify") {
        return;
    }
    let q = crate::capture::sh_quote;
    let me = std::env::current_exe().unwrap_or_else(|_| "crywm".into());
    let line = format!(
        "k=$({} send -w -a crywm -i crywm -A update='Update now' {} {}); [ \"$k\" = update ] && exec {} -e {} --update",
        q(&crate::components::bin("notify").to_string_lossy()),
        q(&format!("{} is out", title(latest))),
        q(&format!("you're {} behind", count(n))),
        cfg.general.terminal,
        q(&me.to_string_lossy()),
    );
    if let Err(e) = Command::new("sh").arg("-c").arg(line).spawn() {
        tracing::warn!("updates: {e}");
    }
}

fn run(dir: &Path, cmd: &str, args: &[&str]) -> bool {
    println!("\x1b[2m$ {cmd} {}\x1b[0m", args.join(" "));
    Command::new(cmd).args(args).current_dir(dir).status().is_ok_and(|s| s.success())
}

fn out(dir: &Path, cmd: &str, args: &[&str]) -> String {
    Command::new(cmd).args(args).current_dir(dir).output().map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap_or_default()
}

fn pause() {
    println!("\npress enter to close");
    let _ = std::io::stdin().read_line(&mut String::new());
}

fn bold(s: &str) -> String {
    format!("\x1b[1m{s}\x1b[0m")
}

/// `crywm --update`. Meant to run in a terminal you can watch.
pub fn update() -> i32 {
    let code = update_inner();
    pause();
    code
}

fn update_inner() -> i32 {
    let cfg = Config::load().unwrap_or_default();
    let exe = std::env::current_exe().ok().and_then(|p| p.canonicalize().ok()).unwrap_or_default();
    let src = PathBuf::from(SRC);
    if exe.starts_with(src.join("target")) {
        return update_source(&cfg, &src, &exe);
    }
    println!("{}  (you have {VERSION})\n", bold("crywm update"));
    let all = match releases(&repo(&cfg)) {
        Ok(r) => r,
        Err(e) => {
            println!("couldn't check github: {e}");
            return 1;
        }
    };
    let (latest, n) = match cry_common::update::compare(VERSION, &all) {
        Status::UpToDate => {
            println!("you're on the newest crywm");
            return 0;
        }
        Status::Behind { latest, count } => (latest, count),
    };
    println!("{}  ({} behind)", bold(&title(&latest)), count(n));
    // what changed in every release we skipped, newest first
    let cur = cry_common::update::parse_version(VERSION);
    for r in all.iter().filter(|r| !r.draft && !r.prerelease && r.version() > cur) {
        if let Some(b) = r.body.as_deref().map(str::trim).filter(|b| !b.is_empty()) {
            println!("\n{}\n{}", bold(&r.tag_name), b.lines().take(25).collect::<Vec<_>>().join("\n"));
        }
    }
    let Some(prefix) = exe.parent().and_then(|b| b.parent()).map(Path::to_path_buf) else {
        println!("\ncouldn't tell where crywm is installed");
        return 1;
    };
    let name = tarball_name(&latest.tag_name);
    let Some(asset) = latest.asset(&name) else {
        println!("\nthis release has no {name} to download yet. try again later");
        return 1;
    };
    let dir = cry_common::cache_dir().join("update");
    let _ = std::fs::create_dir_all(&dir);
    println!("\ndownloading {name} ({:.1} MB)", asset.size as f64 / 1e6);
    let file = match fetch_checked(&latest, &name, &dir) {
        Ok(f) => f,
        Err(e) => {
            println!("{e}");
            return 1;
        }
    };
    // a sane tarball has crywm in bin/ and nothing that climbs out of the prefix
    let list = out(&dir, "tar", &["-tzf", &file.to_string_lossy()]);
    if !list.lines().any(|l| l.trim_start_matches("./") == "bin/crywm") || list.lines().any(|l| l.starts_with('/') || l.split('/').any(|p| p == "..")) {
        println!("the download doesn't look like a crywm release, not installing it");
        return 1;
    }
    let p = prefix.to_string_lossy().to_string();
    let writable = Command::new("test").args(["-w", &format!("{p}/bin")]).status().is_ok_and(|s| s.success());
    if !writable {
        println!("\ninstalling to {p} needs your password");
    }
    let untar = |f: &Path| -> bool {
        let args = ["--no-same-owner", "-xzf", &f.to_string_lossy(), "-C", &p];
        if writable { run(&dir, "tar", &args) } else { run(&dir, "sudo", &[&["tar"][..], &args].concat()) }
    };
    if !untar(&file) {
        println!("\ninstall failed, nothing changed that matters: run crywm --update again");
        return 1;
    }
    // weep's Chromium runtime: only when the release has a different one
    if prefix.join("bin/weep").exists() && latest.asset(RUNTIME).is_some() {
        let marker = prefix.join("lib/weep/.runtime-sha256");
        let have = std::fs::read_to_string(&marker).unwrap_or_default();
        let want = sha_of_release(&latest, RUNTIME).unwrap_or_default();
        if want.is_empty() || have.trim() != want {
            println!("\nweep's browser engine changed, downloading it too");
            match fetch_checked(&latest, RUNTIME, &dir) {
                Ok(f) => {
                    if untar(&f) {
                        let tmp = dir.join("runtime-sha256");
                        let _ = std::fs::write(&tmp, &want);
                        let dst = marker.to_string_lossy().to_string();
                        let t = tmp.to_string_lossy().to_string();
                        if writable { run(&dir, "cp", &[&t, &dst]) } else { run(&dir, "sudo", &["cp", &t, &dst]) };
                    }
                }
                Err(e) => println!("{e} (weep keeps its old engine)"),
            }
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
    println!("\n{} crywm {} is installed. log out and back in to use it", bold("done."), latest.tag_name.trim_start_matches('v'));
    0
}

/// The sha256 a release lists for one of its files (from `<file>.sha256`).
fn sha_of_release(r: &Release, name: &str) -> Option<String> {
    let a = r.asset(&format!("{name}.sha256"))?;
    let o = Command::new("curl").args(["-fsSL", "--max-time", "30", &a.browser_download_url]).output().ok()?;
    let s = String::from_utf8_lossy(&o.stdout).split_whitespace().next()?.to_lowercase();
    (s.len() == 64 && s.chars().all(|c| c.is_ascii_hexdigit())).then_some(s)
}

/// Download a release file and check it against its .sha256.
fn fetch_checked(r: &Release, name: &str, dir: &Path) -> Result<PathBuf, String> {
    let a = r.asset(name).ok_or(format!("the release has no {name}"))?;
    let want = sha_of_release(r, name).ok_or(format!("the release has no checksum for {name}, not trusting it"))?;
    let file = dir.join(name);
    let ok = Command::new("curl")
        .args(["-fL", "--progress-bar", "--max-time", "1800", "-o", &file.to_string_lossy(), &a.browser_download_url])
        .status()
        .is_ok_and(|s| s.success());
    if !ok {
        return Err(format!("couldn't download {name}"));
    }
    let got = out(dir, "sha256sum", &[&file.to_string_lossy()]).split_whitespace().next().unwrap_or("").to_lowercase();
    if got != want {
        let _ = std::fs::remove_file(&file);
        return Err(format!("{name} is damaged (checksum doesn't match), not installing it"));
    }
    Ok(file)
}

/// A dev build (running from the source folder): git pull, then build the
/// same profile you run.
fn update_source(cfg: &Config, src: &Path, exe: &Path) -> i32 {
    println!("{}\nyou run crywm from the source folder, so this pulls and builds\n", bold("crywm update (source)"));
    let branch = cfg.updates.branch.clone();
    if !run(src, "git", &["fetch", "origin", &branch]) {
        println!("\ncouldn't reach github");
        return 1;
    }
    let new = out(src, "git", &["log", "--oneline", "HEAD..FETCH_HEAD"]);
    if new.is_empty() {
        println!("\nthe source is already up to date");
    } else {
        println!("\nnew:\n{new}");
        if !run(src, "git", &["merge", "--ff-only", "FETCH_HEAD"]) {
            println!("\nyour commits and github's went different ways. sort it out with git pull in {}", src.display());
            return 1;
        }
    }
    let args: &[&str] = if exe.starts_with(src.join("target/debug")) { &["build"] } else { &["build", "--release"] };
    if !run(src, "cargo", args) {
        println!("\nthe build failed, your crywm is untouched");
        return 1;
    }
    println!("\n{} log out and back in to use it", bold("built."));
    0
}
