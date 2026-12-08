//! `weep --mem-test URL…`: load pages off-screen (no window), wait until every
//! one has really finished loading, then print RAM use of the whole process
//! tree — the yardstick for the 300 MB / 3 tabs goal.

use cef::*;
use std::time::{Duration, Instant};

/// PSS (proportional RAM, shared pages split fairly) of a process, in KiB.
fn pss_kib(pid: u32) -> u64 {
    std::fs::read_to_string(format!("/proc/{pid}/smaps_rollup"))
        .ok()
        .and_then(|s| s.lines().find(|l| l.starts_with("Pss:")).and_then(|l| l.split_whitespace().nth(1)?.parse().ok()))
        .unwrap_or(0)
}

fn children_of(root: u32) -> Vec<u32> {
    let mut all = vec![root];
    let mut i = 0;
    let procs: Vec<(u32, u32)> = std::fs::read_dir("/proc")
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let pid: u32 = e.file_name().to_str()?.parse().ok()?;
            let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
            let ppid = stat.rsplit_once(')')?.1.split_whitespace().nth(1)?.parse().ok()?;
            Some((pid, ppid))
        })
        .collect();
    while i < all.len() {
        let p = all[i];
        all.extend(procs.iter().filter(|(_, pp)| *pp == p).map(|(c, _)| *c));
        i += 1;
    }
    all
}

/// Live RAM use for `:settings`: total MB and (what, MB) per process kind.
pub fn usage() -> (f64, Vec<(String, f64)>) {
    let mut groups: Vec<(String, f64)> = vec![];
    let mut total = 0.0;
    for pid in children_of(std::process::id()) {
        let mb = pss_kib(pid) as f64 / 1024.0;
        let cmd = std::fs::read_to_string(format!("/proc/{pid}/cmdline")).unwrap_or_default();
        let kind = cmd.split('\0').find_map(|a| a.strip_prefix("--type=")).unwrap_or("browser");
        let sub = cmd.split('\0').find_map(|a| a.strip_prefix("--utility-sub-type=")).unwrap_or("");
        let name = match kind {
            "browser" => "weep + Chromium core",
            "renderer" | "zygote" => "pages",
            "gpu-process" => "graphics",
            "utility" if sub.contains("Network") => "network",
            "utility" => "helpers",
            _ => "helpers",
        };
        total += mb;
        match groups.iter_mut().find(|g| g.0 == name) {
            Some(g) => g.1 += mb,
            None => groups.push((name.to_string(), mb)),
        }
    }
    groups.sort_by(|a, b| b.1.total_cmp(&a.1));
    (total, groups)
}

pub fn measure() {
    {
        let mut total = 0;
        for pid in children_of(std::process::id()) {
            let kib = pss_kib(pid);
            let cmd = std::fs::read_to_string(format!("/proc/{pid}/cmdline")).unwrap_or_default();
            let kind = cmd.split('\0').find_map(|a| a.strip_prefix("--type=")).unwrap_or("browser").to_string();
            let extra = cmd.split('\0').find_map(|a| a.strip_prefix("--utility-sub-type=")).unwrap_or("");
            let roll = std::fs::read_to_string(format!("/proc/{pid}/smaps_rollup")).unwrap_or_default();
            let f = |k: &str| roll.lines().find(|l| l.starts_with(k)).and_then(|l| l.split_whitespace().nth(1)?.parse::<f64>().ok()).unwrap_or(0.0) / 1024.0;
            println!("  {pid:>7}  {:>7.1} MB  (anon {:.1}, file {:.1}, shmem {:.1})  {kind} {extra}", kib as f64 / 1024.0, f("Pss_Anon:"), f("Pss_File:"), f("Pss_Shmem:"));
            total += kib;
        }
        println!("TOTAL {:.1} MB", total as f64 / 1024.0);
        if std::env::var_os("WEEP_SMAPS").is_some() {
            // biggest mapped files in the browser process
            let sm = std::fs::read_to_string(format!("/proc/{}/smaps", std::process::id())).unwrap_or_default();
            let mut per: std::collections::HashMap<String, u64> = Default::default();
            let mut cur = String::new();
            for l in sm.lines() {
                let f: Vec<&str> = l.split_whitespace().collect();
                if f.len() >= 5 && f[0].contains('-') && !l.starts_with(char::is_uppercase) {
                    cur = f.get(5).map(|s| s.to_string()).unwrap_or_else(|| "[anon]".into());
                } else if l.starts_with("Pss:") {
                    *per.entry(cur.clone()).or_default() += f[1].parse::<u64>().unwrap_or(0);
                }
            }
            let mut v: Vec<_> = per.into_iter().collect();
            v.sort_by(|a, b| b.1.cmp(&a.1));
            for (k, kib) in v.iter().take(8) {
                println!("     {:>7.1} MB  {k}", *kib as f64 / 1024.0);
            }
        }
    }
}

fn pump_for(d: Duration) {
    let until = Instant::now() + d;
    while Instant::now() < until {
        do_message_loop_work();
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// After CEF is initialized (with the external message pump).
pub fn run(urls: &[String]) {
    crate::block::start();
    // give the blocklists a moment so measurements include blocking
    pump_for(Duration::from_secs(1));
    let mut tabs = vec![];
    for u in urls {
        let st: crate::engine::Shared = Default::default();
        {
            let mut s = st.borrow_mut();
            s.size = (1280, 800);
            s.scale = 1.0;
        }
        let b = crate::engine::create(&st, &crate::ui::to_url(u));
        tabs.push((u.clone(), st, b));
    }
    let start = Instant::now();
    let limit = Duration::from_secs(std::env::var("WEEP_TIMEOUT").ok().and_then(|s| s.parse().ok()).unwrap_or(45));
    loop {
        do_message_loop_work();
        std::thread::sleep(Duration::from_millis(10));
        let done = tabs.iter().all(|(_, st, _)| {
            let s = st.borrow();
            !s.loading && !s.url.is_empty() && s.painted
        });
        if done || start.elapsed() > limit {
            break;
        }
    }
    let settle = std::env::var("WEEP_SECS").ok().and_then(|s| s.parse().ok()).unwrap_or(8);
    pump_for(Duration::from_secs(settle));
    for (u, st, b) in &tabs {
        let s = st.borrow();
        let blocked = b.as_ref().map(|b| crate::block::blocked_on(b.identifier())).unwrap_or(0);
        let state = if s.error.is_some() { "ERROR" } else if s.loading { "STILL LOADING" } else if s.painted { "loaded" } else { "not painted" };
        println!("  {state:<13} {blocked:>4} blocked  {}  — {}", u, s.title);
    }
    println!("  ({:.1}s to load, then {settle}s settle; {} block rules)", start.elapsed().as_secs_f32() - settle as f32 * 0.0, crate::block::rule_count());
    measure();
    for (_, _, b) in tabs {
        if let Some(h) = b.and_then(|b| b.host()) {
            h.close_browser(1);
        }
    }
    pump_for(Duration::from_millis(500));
}
