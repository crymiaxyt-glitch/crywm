//! Launcher plugins from the store: typing "<keyword> something" runs the
//! plugin with "something" and shows what it prints, one result per line:
//!   title<TAB>subtitle<TAB>action      action = copy:TEXT | open:URL | run:COMMAND
use cry_common::store::{self, Manifest};
use std::{
    process::{Command, Stdio},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub title: String,
    pub sub: String,
    pub action: String,
}

#[derive(Default)]
pub struct State {
    /// (plugin id, query) the results are for
    pub asked: Option<(String, String)>,
    pub items: Vec<Item>,
    pub running: bool,
}

pub struct Plugins {
    pub list: Vec<Manifest>,
    pub state: Arc<Mutex<State>>,
}

pub fn parse(out: &str) -> Vec<Item> {
    out.lines()
        .filter(|l| !l.trim().is_empty())
        .take(30)
        .map(|l| {
            let mut p = l.splitn(3, '\t');
            let title = p.next().unwrap_or("").trim().to_string();
            let sub = p.next().unwrap_or("").trim().to_string();
            let action = p.next().map(|a| a.trim().to_string()).filter(|a| !a.is_empty()).unwrap_or_else(|| format!("copy:{title}"));
            Item { title, sub, action }
        })
        .collect()
}

impl Plugins {
    pub fn load() -> Plugins {
        Plugins {
            list: store::installed().into_iter().filter(|m| m.kind == "launcher" && m.run.as_ref().is_some_and(|r| !r.keyword.is_empty())).collect(),
            state: Default::default(),
        }
    }

    /// Which plugin a query is for: ("em", "smile") from "em smile".
    pub fn route<'a>(&'a self, q: &'a str) -> Option<(&'a Manifest, &'a str)> {
        // needs the space, so typing "em" still searches apps like emacs
        let (kw, rest) = q.split_once(' ')?;
        let m = self.list.iter().find(|m| m.run.as_ref().is_some_and(|r| r.keyword.eq_ignore_ascii_case(kw)))?;
        Some((m, rest.trim()))
    }

    /// Ask the plugin in the background (at most one run at a time); `repaint` when done.
    pub fn ask(&self, m: &Manifest, query: &str, repaint: impl Fn() + Send + 'static) {
        let key = (m.id.clone(), query.to_string());
        {
            let mut g = self.state.lock().unwrap();
            if g.running || g.asked.as_ref() == Some(&key) {
                return;
            }
            g.running = true;
        }
        let (m, state) = (m.clone(), self.state.clone());
        std::thread::spawn(move || {
            let items = m.exec_path().map(|exe| run(&exe, &m, &key.1)).unwrap_or_default();
            let mut g = state.lock().unwrap();
            g.items = items;
            g.asked = Some(key);
            g.running = false;
            repaint();
        });
    }
}

fn run(exe: &std::path::Path, m: &Manifest, query: &str) -> Vec<Item> {
    let Ok(mut child) = Command::new(exe).arg(query).current_dir(m.dir()).env("CRYWM_PLUGIN", &m.id).stdout(Stdio::piped()).stderr(Stdio::null()).spawn() else {
        return vec![Item { title: format!("{} can't run", m.name), sub: exe.display().to_string(), action: "copy:".into() }];
    };
    let t = Instant::now();
    while matches!(child.try_wait(), Ok(None)) {
        if t.elapsed() > Duration::from_secs(5) {
            let _ = child.kill();
            let _ = child.wait();
            return vec![Item { title: format!("{} took too long", m.name), sub: String::new(), action: "copy:".into() }];
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let mut out = String::new();
    if let Some(mut so) = child.stdout.take() {
        use std::io::Read;
        let _ = so.by_ref().take(64 * 1024).read_to_string(&mut out);
    }
    parse(&out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_lines() {
        let v = parse("😀\tgrinning face\tcopy:😀\nhello\n\nsite\tdocs\topen:https://example.org\n");
        assert_eq!(v.len(), 3);
        assert_eq!(v[0], Item { title: "😀".into(), sub: "grinning face".into(), action: "copy:😀".into() });
        assert_eq!(v[1].action, "copy:hello");
        assert_eq!(v[2].action, "open:https://example.org");
    }
}
