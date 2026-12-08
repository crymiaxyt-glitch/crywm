//! Wi-Fi through NetworkManager's nmcli: list, connect, disconnect, radio on/off.
//! Everything that shells out runs on a thread; results land in `Wifi` behind a mutex.

use cry_shell::Waker;
use std::{
    io::Write,
    process::{Command, Stdio},
    sync::{Arc, Mutex},
    time::Instant,
};

#[derive(Clone, Debug, PartialEq)]
pub struct Net {
    pub ssid: String,
    /// 0..100
    pub signal: u8,
    pub secure: bool,
    /// nmcli SECURITY column, e.g. "WPA2 WPA3"
    pub security: String,
    pub active: bool,
    /// we have a saved connection for it
    pub known: bool,
}

#[derive(Default)]
pub struct Wifi {
    pub nets: Vec<Net>,
    pub enabled: Option<bool>,
    pub scanning: bool,
    /// SSID being connected to
    pub busy: Option<String>,
    /// (text, is_error)
    pub msg: Option<(String, bool)>,
    /// a saved network refused its stored password: ask for a new one
    pub need_password: Option<String>,
    pub scanned_at: Option<Instant>,
    /// bumped when a connect finishes, so the bar can refresh its pill
    pub changed: u64,
}

pub type Shared = Arc<Mutex<Wifi>>;

/// Split an nmcli -t line on unescaped ':' and unescape `\:` / `\\`.
pub fn split_terse(line: &str) -> Vec<String> {
    let mut out = vec![String::new()];
    let mut it = line.chars();
    while let Some(c) = it.next() {
        match c {
            '\\' => {
                if let Some(n) = it.next() {
                    out.last_mut().unwrap().push(n);
                }
            }
            ':' => out.push(String::new()),
            c => out.last_mut().unwrap().push(c),
        }
    }
    out
}

fn nmcli(args: &[&str]) -> Result<String, String> {
    let o = Command::new("nmcli").args(args).stdin(Stdio::null()).output().map_err(|e| format!("nmcli: {e}"))?;
    if o.status.success() {
        Ok(String::from_utf8_lossy(&o.stdout).into_owned())
    } else {
        Err(clean_err(&String::from_utf8_lossy(&o.stderr)))
    }
}

fn clean_err(s: &str) -> String {
    let s = s.trim();
    let s = s.strip_prefix("Error: ").unwrap_or(s);
    let s = s.lines().next().unwrap_or(s);
    if s.contains("Insufficient privileges") || s.contains("not authorized") {
        return "not allowed: that network is saved system-wide, which needs admin rights".into();
    }
    if s.contains("Secrets were required") || s.contains("802-1X supplicant") || s.contains("Invalid passphrase") || s.contains("No secrets") {
        "wrong password".into()
    } else {
        s.to_string()
    }
}

pub fn parse_list(text: &str, known: &[String]) -> Vec<Net> {
    let mut nets: Vec<Net> = vec![];
    for line in text.lines() {
        let f = split_terse(line);
        if f.len() < 4 || f[1].is_empty() {
            continue; // hidden networks have no name
        }
        let n = Net {
            ssid: f[1].clone(),
            signal: f[2].parse().unwrap_or(0),
            secure: !f[3].trim().is_empty() && f[3].trim() != "--",
            security: f[3].trim().to_string(),
            active: f[0].trim() == "*",
            known: known.contains(&f[1]),
        };
        // one row per name: the access point we're on, else the strongest
        match nets.iter_mut().find(|x| x.ssid == n.ssid) {
            Some(x) => {
                if n.active || (!x.active && n.signal > x.signal) {
                    *x = n;
                }
            }
            None => nets.push(n),
        }
    }
    nets.sort_by(|a, b| b.active.cmp(&a.active).then(b.known.cmp(&a.known)).then(b.signal.cmp(&a.signal)));
    nets
}

fn known_wifi() -> Vec<String> {
    nmcli(&["-t", "-f", "NAME,TYPE", "con", "show"])
        .unwrap_or_default()
        .lines()
        .map(split_terse)
        .filter(|f| f.len() >= 2 && f[1].contains("wireless"))
        .map(|f| f[0].clone())
        .collect()
}

/// Refresh the list. `rescan` asks the card for a fresh scan (takes a few seconds).
pub fn refresh(w: &Shared, waker: &Waker, rescan: bool) {
    {
        let mut g = w.lock().unwrap();
        if g.scanning {
            return;
        }
        g.scanning = true;
    }
    let (w, waker) = (w.clone(), waker.clone());
    std::thread::spawn(move || {
        let enabled = nmcli(&["radio", "wifi"]).ok().map(|s| s.trim() == "enabled");
        let known = known_wifi();
        let list = nmcli(&["-t", "-f", "IN-USE,SSID,SIGNAL,SECURITY", "dev", "wifi", "list", "--rescan", if rescan { "yes" } else { "no" }]);
        let mut g = w.lock().unwrap();
        g.enabled = enabled;
        match list {
            Ok(t) => g.nets = parse_list(&t, &known),
            Err(e) if enabled == Some(true) => g.msg = Some((e, true)),
            Err(_) => g.nets.clear(),
        }
        g.scanning = false;
        g.scanned_at = Some(Instant::now());
        drop(g);
        waker.wake();
    });
}

/// Connect: saved networks come up with their stored password; new secured
/// ones need `password` (sent to nmcli on stdin, never on the command line).
pub fn connect(w: &Shared, waker: &Waker, net: &Net, password: Option<String>) {
    {
        let mut g = w.lock().unwrap();
        g.busy = Some(net.ssid.clone());
        g.msg = None;
        g.need_password = None;
    }
    let (w, waker, net) = (w.clone(), waker.clone(), net.clone());
    std::thread::spawn(move || {
        let res = if net.known && password.is_none() {
            nmcli(&["con", "up", "id", &net.ssid])
        } else if let Some(mut pw) = password {
            let r = connect_with_password(&net, &pw);
            // wipe our copy
            unsafe {
                for b in pw.as_bytes_mut() {
                    std::ptr::write_volatile(b, 0);
                }
            }
            r
        } else {
            // `private yes`: saved as the user's own profile, which needs no admin rights
            nmcli(&["dev", "wifi", "connect", &net.ssid, "private", "yes"])
        };
        let mut g = w.lock().unwrap();
        g.busy = None;
        match res {
            Ok(_) => g.msg = Some((format!("connected to {}", net.ssid), false)),
            Err(e) => {
                if e == "wrong password" || (net.secure && e.contains("ecret")) {
                    g.need_password = Some(net.ssid.clone());
                }
                g.msg = Some((e, true));
            }
        }
        g.changed += 1;
        drop(g);
        waker.wake();
        refresh(&w, &waker, false);
    });
}

/// Bring a network up with a password. The password goes to nmcli through
/// `passwd-file /dev/stdin`, never on the command line (where `ps` could see it).
fn connect_with_password(net: &Net, pw: &str) -> Result<String, String> {
    let mut created = false;
    if !net.known {
        let sec = &net.security;
        if sec.contains("802.1X") {
            return Err("enterprise (802.1X) networks: use the network settings".into());
        }
        let km = if sec.contains("WPA3") && !sec.contains("WPA2") && !sec.contains("WPA1") { "sae" } else { "wpa-psk" };
        // owned by this user: NetworkManager lets users add their own profiles
        // without a polkit password prompt (system-wide ones need admin rights)
        let owner = format!("user:{}", user_name());
        nmcli(&["con", "add", "type", "wifi", "con-name", &net.ssid, "ssid", &net.ssid, "wifi-sec.key-mgmt", km, "connection.permissions", &owner])?;
        created = true;
    }
    let run = || -> Result<String, String> {
        let mut child = Command::new("nmcli")
            .args(["--wait", "40", "con", "up", "id", &net.ssid, "passwd-file", "/dev/stdin"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("nmcli: {e}"))?;
        if let Some(mut si) = child.stdin.take() {
            let _ = si.write_all(format!("802-11-wireless-security.psk:{pw}\n").as_bytes());
        }
        let o = child.wait_with_output().map_err(|e| e.to_string())?;
        if o.status.success() {
            Ok(String::new())
        } else {
            Err(clean_err(&(String::from_utf8_lossy(&o.stderr).to_string() + &String::from_utf8_lossy(&o.stdout))))
        }
    };
    let r = run();
    if r.is_err() && created {
        // don't leave a profile with a bad password behind
        let _ = nmcli(&["con", "delete", "id", &net.ssid]);
    }
    if r.is_ok() && created {
        // make sure the password was kept for next time
        let saved = nmcli(&["-s", "-g", "802-11-wireless-security.psk", "con", "show", "id", &net.ssid]).unwrap_or_default();
        if saved.trim().is_empty() {
            let _ = nmcli(&["con", "modify", "id", &net.ssid, "wifi-sec.psk", pw]);
        }
    }
    r
}

fn user_name() -> String {
    std::env::var("USER")
        .ok()
        .filter(|u| !u.is_empty())
        .or_else(|| Command::new("id").arg("-un").output().ok().map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()))
        .unwrap_or_default()
}

pub fn disconnect(w: &Shared, waker: &Waker, ssid: &str) {
    let (w, waker, ssid) = (w.clone(), waker.clone(), ssid.to_string());
    std::thread::spawn(move || {
        let r = nmcli(&["con", "down", "id", &ssid]);
        let mut g = w.lock().unwrap();
        g.msg = Some(match r {
            Ok(_) => (format!("disconnected from {ssid}"), false),
            Err(e) => (e, true),
        });
        g.changed += 1;
        drop(g);
        waker.wake();
        refresh(&w, &waker, false);
    });
}

pub fn set_radio(w: &Shared, waker: &Waker, on: bool) {
    let (w, waker) = (w.clone(), waker.clone());
    std::thread::spawn(move || {
        if let Err(e) = nmcli(&["radio", "wifi", if on { "on" } else { "off" }]) {
            w.lock().unwrap().msg = Some((e, true));
        }
        w.lock().unwrap().changed += 1;
        waker.wake();
        if on {
            std::thread::sleep(std::time::Duration::from_secs(2));
        }
        refresh(&w, &waker, on);
    });
}

/// Forget a saved network.
pub fn forget(w: &Shared, waker: &Waker, ssid: &str) {
    let (w, waker, ssid) = (w.clone(), waker.clone(), ssid.to_string());
    std::thread::spawn(move || {
        let r = nmcli(&["con", "delete", "id", &ssid]);
        w.lock().unwrap().msg = Some(match r {
            Ok(_) => (format!("forgot {ssid}"), false),
            Err(e) => (e, true),
        });
        waker.wake();
        refresh(&w, &waker, false);
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parse() {
        assert_eq!(split_terse(r"*:my\:net:80:WPA2"), vec!["*", "my:net", "80", "WPA2"]);
        let t = " :Home:40:WPA2\n*:Home:70:WPA2\n :Cafe:90:\n :Other:50:WPA1 WPA2\n :::\n";
        let n = parse_list(t, &["Other".to_string()]);
        assert_eq!(n.iter().map(|x| x.ssid.as_str()).collect::<Vec<_>>(), vec!["Home", "Other", "Cafe"]);
        assert!(n[0].active && n[0].signal == 70);
        assert!(!n[2].secure && n[1].known);
        assert_eq!(clean_err("Error: Connection activation failed: Secrets were required, but not provided."), "wrong password");
    }
}
