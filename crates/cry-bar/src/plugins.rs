//! Bar modules from the plugin store: each runs its program every `interval`
//! seconds and shows the first line it prints (the second line is the tooltip).
use cry_common::store::{self, Manifest};
use cry_shell::Waker;
use std::{
    collections::HashMap,
    process::{Command, Stdio},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

#[derive(Default, Clone)]
pub struct Out {
    pub name: String,
    pub text: String,
    pub tip: String,
    pub click: String,
}

#[derive(Default)]
pub struct State {
    /// by plugin id, in name order
    pub mods: Vec<(String, Out)>,
    /// ids clicked: run again right away
    pub poke: Vec<String>,
}

pub type Shared = Arc<Mutex<State>>;

/// Run with a time limit; the first two lines of output.
fn run(m: &Manifest) -> (String, String) {
    let Some(exe) = m.exec_path() else { return ("plugin broken".into(), String::new()) };
    let child = Command::new(&exe).current_dir(m.dir()).env("CRYWM_PLUGIN", &m.id).stdout(Stdio::piped()).stderr(Stdio::null()).spawn();
    let Ok(mut child) = child else { return ("can't run".into(), exe.display().to_string()) };
    let t = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if t.elapsed() < Duration::from_secs(10) => std::thread::sleep(Duration::from_millis(50)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return ("timed out".into(), String::new());
            }
        }
    }
    let mut out = String::new();
    if let Some(mut so) = child.stdout.take() {
        use std::io::Read;
        let _ = so.by_ref().take(4096).read_to_string(&mut out);
    }
    let mut lines = out.lines().map(|l| l.trim().chars().take(80).collect::<String>());
    (lines.next().unwrap_or_default(), lines.next().unwrap_or_default())
}

pub fn start(waker: Waker) -> Shared {
    let s: Shared = Default::default();
    let out = s.clone();
    std::thread::spawn(move || {
        let mut last: HashMap<String, Instant> = HashMap::new();
        let mut list: Vec<Manifest> = vec![];
        let mut listed = Instant::now() - Duration::from_secs(60);
        loop {
            if listed.elapsed() >= Duration::from_secs(5) {
                list = store::installed().into_iter().filter(|m| m.kind == "bar-module").collect();
                listed = Instant::now();
                let ids: Vec<&str> = list.iter().map(|m| m.id.as_str()).collect();
                let mut g = s.lock().unwrap();
                let before = g.mods.len();
                g.mods.retain(|(id, _)| ids.contains(&id.as_str()));
                if g.mods.len() != before {
                    waker.wake();
                }
            }
            let poke = std::mem::take(&mut s.lock().unwrap().poke);
            for m in &list {
                let every = Duration::from_secs(m.run.as_ref().map(|r| r.interval).unwrap_or(0).max(1));
                let due = last.get(&m.id).is_none_or(|t| t.elapsed() >= every) || poke.contains(&m.id);
                if !due {
                    continue;
                }
                last.insert(m.id.clone(), Instant::now());
                let (text, tip) = run(m);
                let o = Out { name: m.name.clone(), text, tip, click: m.run.as_ref().map(|r| r.click.clone()).unwrap_or_default() };
                let mut g = s.lock().unwrap();
                match g.mods.iter_mut().find(|(id, _)| *id == m.id) {
                    Some((_, old)) => *old = o,
                    None => {
                        g.mods.push((m.id.clone(), o));
                        g.mods.sort_by(|a, b| a.1.name.cmp(&b.1.name));
                    }
                }
                drop(g);
                waker.wake();
            }
            std::thread::sleep(Duration::from_millis(250));
        }
    });
    out
}

/// A click: run the plugin's click command in its folder, then refresh it.
pub fn click(s: &Shared, id: &str, cmd: &str) {
    if !cmd.is_empty() {
        let _ = Command::new("sh").arg("-c").arg(cmd).current_dir(store::plugins_dir().join(id)).env("CRYWM_PLUGIN", id).spawn();
    }
    s.lock().unwrap().poke.push(id.to_string());
}
