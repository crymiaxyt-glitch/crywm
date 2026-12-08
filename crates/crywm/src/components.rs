//! Supervisor for the cry-* daemons (bar, dock, notify, osd, hint).
//! Enabled ones are started, restarted with backoff if they crash, and
//! stopped when switched off in the config — all live.

use std::{
    collections::HashMap,
    path::PathBuf,
    process::{Child, Command},
    time::{Duration, Instant},
};

use cry_common::config::Config;

/// Long-running components. (launcher / power are started on demand.)
const DAEMONS: &[&str] = &["bar", "dock", "notify", "osd", "quotes"];

struct Proc {
    child: Child,
    started: Instant,
}

#[derive(Default)]
pub struct Supervisor {
    running: HashMap<&'static str, Proc>,
    /// recent crash times per component
    crashes: HashMap<&'static str, Vec<Instant>>,
    given_up: Vec<&'static str>,
    hint: Option<Child>,
    hint_shown: bool,
    /// components we already said are missing
    warned: Vec<&'static str>,
    /// X display for components (and the apps they launch)
    pub display: Option<u32>,
    /// don't start anything yet (waiting for XWayland so they get DISPLAY)
    pub hold: bool,
    /// script plugins from the store, by id
    scripts: HashMap<String, Proc>,
    script_crashes: HashMap<String, Vec<Instant>>,
    scripts_given_up: Vec<String>,
}

/// `cry-<name>` next to the crywm binary, else from PATH.
pub fn bin(name: &str) -> PathBuf {
    let file = format!("cry-{name}");
    std::env::current_exe()
        .ok()
        .map(|p| p.with_file_name(&file))
        .filter(|p| p.is_file())
        .unwrap_or_else(|| file.into())
}

pub fn available(name: &str) -> bool {
    let b = bin(name);
    b.is_absolute() || cry_common::which(&b.to_string_lossy())
}

impl Supervisor {
    /// Start what's enabled, stop what isn't. Called at startup, on reload and every 2s.
    pub fn sync(&mut self, cfg: &Config) {
        if self.hold {
            return;
        }
        for &name in DAEMONS {
            let want = cfg.components.get(name) && !self.given_up.contains(&name);
            // reap exited children
            if let Some(p) = self.running.get_mut(name) {
                if let Ok(Some(status)) = p.child.try_wait() {
                    let lived = p.started.elapsed();
                    self.running.remove(name);
                    if want {
                        tracing::warn!("cry-{name} exited ({status}) after {:.0?}, restarting", lived);
                        let c = self.crashes.entry(name).or_default();
                        c.retain(|t| t.elapsed() < Duration::from_secs(60));
                        c.push(Instant::now());
                        if c.len() >= 5 {
                            tracing::error!("cry-{name} keeps crashing, giving up (fix it, then reload with mod+shift+r)");
                            self.given_up.push(name);
                            continue;
                        }
                    }
                }
            }
            let running = self.running.contains_key(name);
            if want && !running {
                if !available(name) {
                    if !self.warned.contains(&name) {
                        self.warned.push(name);
                        tracing::warn!("cry-{name} is enabled but not installed (cargo build --release in ~/crywm)");
                    }
                    continue;
                }
                if let Some(child) = start(name, self.display) {
                    self.running.insert(name, Proc { child, started: Instant::now() });
                }
            } else if !want && running {
                if let Some(mut p) = self.running.remove(name) {
                    tracing::info!("stopping cry-{name}");
                    let _ = p.child.kill();
                    let _ = p.child.wait();
                }
            }
        }

        self.sync_scripts();

        // the "you haven't configured X yet" banner
        if let Some(h) = &mut self.hint {
            if let Ok(Some(_)) = h.try_wait() {
                self.hint = None;
            }
        }
        if cfg.components.hint && !self.hint_shown && self.hint.is_none() {
            let missing: Vec<&str> = cry_common::apps::COMPONENTS
                .iter()
                .map(|(n, _, _)| *n)
                .filter(|n| cfg.components.get(n) && !cry_common::apps::configured(n))
                .collect();
            if !missing.is_empty() && available("hint") {
                self.hint_shown = true;
                self.hint = start("hint", self.display);
            }
        }
    }

    /// Script plugins: run every installed one, restart crashes (give up after
    /// 5 in a minute), stop the ones that were removed.
    fn sync_scripts(&mut self) {
        let want: HashMap<String, cry_common::store::Manifest> = cry_common::store::installed()
            .into_iter()
            .filter(|m| m.kind == "script" && !self.scripts_given_up.contains(&m.id))
            .map(|m| (m.id.clone(), m))
            .collect();
        let ids: Vec<String> = self.scripts.keys().cloned().collect();
        for id in ids {
            let p = self.scripts.get_mut(&id).unwrap();
            if !want.contains_key(&id) {
                tracing::info!("plugin {id}: removed, stopping");
                let _ = p.child.kill();
                let _ = p.child.wait();
                self.scripts.remove(&id);
                continue;
            }
            if let Ok(Some(status)) = p.child.try_wait() {
                tracing::warn!("plugin {id} exited ({status}), restarting");
                self.scripts.remove(&id);
                let c = self.script_crashes.entry(id.clone()).or_default();
                c.retain(|t| t.elapsed() < Duration::from_secs(60));
                c.push(Instant::now());
                if c.len() >= 5 {
                    tracing::error!("plugin {id} keeps exiting, giving up (reload with mod+shift+r to try again)");
                    self.scripts_given_up.push(id);
                }
            }
        }
        for (id, m) in want {
            if self.scripts.contains_key(&id) || self.scripts_given_up.contains(&id) {
                continue;
            }
            let Some(exe) = m.exec_path() else { continue };
            let mut cmd = Command::new(&exe);
            cmd.current_dir(m.dir()).env("CRYWM_PLUGIN", &id);
            match self.display {
                Some(n) => cmd.env("DISPLAY", format!(":{n}")),
                None => cmd.env_remove("DISPLAY"),
            };
            match cmd.spawn() {
                Ok(child) => {
                    tracing::info!("started plugin {id} (pid {})", child.id());
                    self.scripts.insert(id, Proc { child, started: Instant::now() });
                }
                Err(e) => {
                    tracing::error!("plugin {id}: {e}");
                    self.scripts_given_up.push(id);
                }
            }
        }
    }

    /// Reload re-arms crashed components and the hint banner.
    pub fn reset(&mut self) {
        self.scripts_given_up.clear();
        self.script_crashes.clear();
        self.warned.clear();
        self.given_up.clear();
        self.crashes.clear();
        self.hint_shown = false;
    }

    pub fn stop_all(&mut self) {
        for (_, mut p) in self.running.drain() {
            let _ = p.child.kill();
            let _ = p.child.wait();
        }
        for (_, mut p) in self.scripts.drain() {
            let _ = p.child.kill();
            let _ = p.child.wait();
        }
        if let Some(mut h) = self.hint.take() {
            let _ = h.kill();
            let _ = h.wait();
        }
    }
}

impl Drop for Supervisor {
    fn drop(&mut self) {
        self.stop_all();
    }
}

fn start(name: &str, display: Option<u32>) -> Option<Child> {
    let b = bin(name);
    let mut cmd = Command::new(&b);
    match display {
        Some(n) => cmd.env("DISPLAY", format!(":{n}")),
        None => cmd.env_remove("DISPLAY"),
    };
    match cmd.spawn() {
        Ok(c) => {
            tracing::info!("started cry-{name} (pid {})", c.id());
            Some(c)
        }
        Err(e) => {
            tracing::error!("cry-{name}: {e}");
            None
        }
    }
}
