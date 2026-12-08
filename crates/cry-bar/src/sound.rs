//! The sound panel behind the volume pill: output devices (pactl, which
//! PipeWire also speaks) and what's playing (MPRIS over D-Bus).

use std::{
    collections::HashMap,
    process::Command,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};

use cry_shell::Waker;
use zbus::zvariant::OwnedValue;

#[derive(Clone, Debug, PartialEq)]
pub struct Sink {
    pub name: String,
    pub desc: String,
    pub default: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Player {
    pub bus: String,
    pub app: String,
    pub title: String,
    pub artist: String,
    pub playing: bool,
}

#[derive(Default)]
pub struct Sound {
    pub sinks: Vec<Sink>,
    pub players: Vec<Player>,
    pub loaded: bool,
}

pub type Shared = Arc<Mutex<Sound>>;

/// Refresh once a second while the panel is open.
pub fn start(open: Arc<AtomicBool>, waker: Waker) -> Shared {
    let s: Shared = Default::default();
    let out = s.clone();
    std::thread::spawn(move || {
        let conn = zbus::blocking::Connection::session().ok();
        loop {
            if open.load(Ordering::Relaxed) {
                let sinks = sinks();
                let players = conn.as_ref().map(players).unwrap_or_default();
                {
                    let mut g = s.lock().unwrap();
                    let changed = !g.loaded || g.sinks != sinks || g.players != players;
                    g.sinks = sinks;
                    g.players = players;
                    g.loaded = true;
                    if changed {
                        waker.wake();
                    }
                }
                std::thread::sleep(Duration::from_millis(1000));
            } else {
                std::thread::sleep(Duration::from_millis(250));
            }
        }
    });
    out
}

fn out(cmd: &str, args: &[&str]) -> Option<String> {
    let o = Command::new(cmd).args(args).output().ok()?;
    o.status.success().then(|| String::from_utf8_lossy(&o.stdout).into_owned())
}

/// `pactl list sinks` (the plain text form: works on every pactl version).
pub fn parse_sinks(text: &str, default: &str) -> Vec<Sink> {
    let mut v = vec![];
    let mut name = None;
    for l in text.lines() {
        let l = l.trim();
        if l.starts_with("Sink #") {
            name = None;
        } else if let Some(n) = l.strip_prefix("Name: ") {
            name = Some(n.to_string());
        } else if let Some(d) = l.strip_prefix("Description: ") {
            if let Some(n) = name.take() {
                v.push(Sink { default: n == default, name: n, desc: d.to_string() });
            }
        }
    }
    v
}

fn sinks() -> Vec<Sink> {
    let default = out("pactl", &["get-default-sink"]).unwrap_or_default();
    out("pactl", &["list", "sinks"]).map(|t| parse_sinks(&t, default.trim())).unwrap_or_default()
}

pub fn set_sink(name: &str) {
    let _ = Command::new("pactl").args(["set-default-sink", name]).status();
}

fn players(conn: &zbus::blocking::Connection) -> Vec<Player> {
    let Ok(dbus) = zbus::blocking::fdo::DBusProxy::new(conn) else { return vec![] };
    let Ok(names) = dbus.list_names() else { return vec![] };
    let mut v = vec![];
    for n in names.iter().map(|n| n.to_string()).filter(|n| n.starts_with("org.mpris.MediaPlayer2.")) {
        let Ok(p) = zbus::blocking::Proxy::new(conn, n.as_str(), "/org/mpris/MediaPlayer2", "org.mpris.MediaPlayer2.Player") else { continue };
        let status: String = p.get_property("PlaybackStatus").unwrap_or_default();
        let meta: HashMap<String, OwnedValue> = p.get_property("Metadata").unwrap_or_default();
        let title = meta.get("xesam:title").and_then(|v| String::try_from(v.clone()).ok()).unwrap_or_default();
        let artist = meta
            .get("xesam:artist")
            .and_then(|v| Vec::<String>::try_from(v.clone()).ok())
            .map(|a| a.join(", "))
            .unwrap_or_default();
        let app = zbus::blocking::Proxy::new(conn, n.as_str(), "/org/mpris/MediaPlayer2", "org.mpris.MediaPlayer2")
            .ok()
            .and_then(|r| r.get_property::<String>("Identity").ok())
            .unwrap_or_else(|| n.trim_start_matches("org.mpris.MediaPlayer2.").split('.').next().unwrap_or("").to_string());
        if status == "Stopped" && title.is_empty() {
            continue;
        }
        drop(p);
        v.push(Player { bus: n.clone(), app, title, artist, playing: status == "Playing" });
    }
    // the playing one first
    v.sort_by_key(|p| !p.playing);
    v
}

/// "PlayPause", "Next" or "Previous".
pub fn control(bus: &str, method: &'static str) {
    let bus = bus.to_string();
    std::thread::spawn(move || {
        if let Ok(conn) = zbus::blocking::Connection::session() {
            let _ = conn.call_method(Some(bus.as_str()), "/org/mpris/MediaPlayer2", Some("org.mpris.MediaPlayer2.Player"), method, &());
        }
    });
}

#[cfg(test)]
mod tests {
    #[test]
    fn sinks() {
        let t = "Sink #47\n\tState: RUNNING\n\tName: alsa_output.pci.analog-stereo\n\tDescription: Built-in Audio Analog Stereo\n\tDriver: PipeWire\n\nSink #52\n\tName: bluez_output.AA\n\tDescription: WH-1000XM4\n";
        let v = super::parse_sinks(t, "bluez_output.AA");
        assert_eq!(v.len(), 2);
        assert_eq!(v[0].desc, "Built-in Audio Analog Stereo");
        assert!(!v[0].default && v[1].default);
    }
}
