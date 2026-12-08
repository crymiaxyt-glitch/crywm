//! System tray: cry-bar is the StatusNotifierWatcher and the host.
//!
//! Apps (Discord, Steam, nm-applet, ...) register an org.kde.StatusNotifierItem;
//! we read its icon and title, and talk com.canonical.dbusmenu for its menu.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};

use cry_shell::{egui::ColorImage, Waker};
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};

const WATCHER: &str = "org.kde.StatusNotifierWatcher";
const ITEM: &str = "org.kde.StatusNotifierItem";
const MENU: &str = "com.canonical.dbusmenu";

#[derive(Clone)]
pub struct Item {
    /// unique bus name + object path
    pub bus: String,
    pub path: String,
    pub id: String,
    pub title: String,
    pub icon_name: String,
    pub theme_path: String,
    pub pixmap: Option<Arc<ColorImage>>,
    pub menu: Option<String>,
    pub item_is_menu: bool,
    pub status: String,
    /// bumped when the icon changes (texture cache key)
    pub rev: u64,
}

impl Item {
    pub fn key(&self) -> String {
        format!("{}{}", self.bus, self.path)
    }
}

#[derive(Clone, Debug, Default)]
pub struct MenuNode {
    pub id: i32,
    pub label: String,
    pub enabled: bool,
    pub visible: bool,
    pub separator: bool,
    /// None = not a toggle; Some(on)
    pub toggle: Option<bool>,
    pub children: Vec<MenuNode>,
}

#[derive(Default)]
pub struct Tray {
    pub items: Vec<Item>,
    pub changed: u64,
}

pub type Shared = Arc<Mutex<Tray>>;

struct Watcher {
    tray: Shared,
    waker: Waker,
    conn: Arc<Mutex<Option<zbus::blocking::Connection>>>,
}

#[zbus::interface(name = "org.kde.StatusNotifierWatcher")]
impl Watcher {
    fn register_status_notifier_item(&self, service: &str, #[zbus(header)] hdr: zbus::message::Header<'_>) {
        let sender = hdr.sender().map(|s| s.to_string()).unwrap_or_default();
        // either a bus name (path is the default) or an object path on the sender
        let (bus, path) = if service.starts_with('/') {
            (sender, service.to_string())
        } else if service.is_empty() {
            (sender, "/StatusNotifierItem".to_string())
        } else {
            (service.to_string(), "/StatusNotifierItem".to_string())
        };
        let Some(conn) = self.conn.lock().unwrap().clone() else { return };
        let (tray, waker) = (self.tray.clone(), self.waker.clone());
        std::thread::spawn(move || watch_item(conn, tray, waker, bus, path));
    }

    fn register_status_notifier_host(&self, _service: &str) {}

    #[zbus(property)]
    fn registered_status_notifier_items(&self) -> Vec<String> {
        self.tray.lock().unwrap().items.iter().map(|i| format!("{}{}", i.bus, i.path)).collect()
    }

    #[zbus(property)]
    fn is_status_notifier_host_registered(&self) -> bool {
        true
    }

    #[zbus(property)]
    fn protocol_version(&self) -> i32 {
        0
    }
}

/// ARGB32 (network byte order) → RGBA; picks the size closest to 48 px.
fn pixmap(v: Vec<(i32, i32, Vec<u8>)>) -> Option<ColorImage> {
    let (w, h, data) = v
        .into_iter()
        .filter(|(w, h, d)| *w > 0 && *h > 0 && d.len() >= (*w * *h * 4) as usize)
        .min_by_key(|(w, _, _)| (w - 48).abs())?;
    let mut rgba = Vec::with_capacity(data.len());
    for px in data.chunks_exact(4).take((w * h) as usize) {
        rgba.extend_from_slice(&[px[1], px[2], px[3], px[0]]);
    }
    Some(ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &rgba))
}

fn fetch(conn: &zbus::blocking::Connection, bus: &str, path: &str) -> Option<Item> {
    let p = zbus::blocking::Proxy::new(conn, bus.to_string(), path.to_string(), ITEM).ok()?;
    let s = |name: &str| p.get_property::<String>(name).unwrap_or_default();
    let pix = p.get_property::<Vec<(i32, i32, Vec<u8>)>>("IconPixmap").ok().and_then(pixmap).map(Arc::new);
    Some(Item {
        bus: bus.into(),
        path: path.into(),
        id: s("Id"),
        title: s("Title"),
        icon_name: s("IconName"),
        theme_path: s("IconThemePath"),
        pixmap: pix,
        menu: p.get_property::<OwnedObjectPath>("Menu").ok().map(|m| m.to_string()).filter(|m| m != "/"),
        item_is_menu: p.get_property::<bool>("ItemIsMenu").unwrap_or(false),
        status: s("Status"),
        rev: 0,
    })
}

fn upsert(tray: &Shared, waker: &Waker, mut it: Item) {
    let mut t = tray.lock().unwrap();
    t.changed += 1;
    it.rev = t.changed;
    match t.items.iter_mut().find(|x| x.key() == it.key()) {
        Some(x) => *x = it,
        None => t.items.push(it),
    }
    drop(t);
    waker.wake();
}

fn watch_item(conn: zbus::blocking::Connection, tray: Shared, waker: Waker, bus: String, path: String) {
    let Some(it) = fetch(&conn, &bus, &path) else { return };
    let key = it.key();
    upsert(&tray, &waker, it);
    let _ = conn.emit_signal(None::<&str>, "/StatusNotifierWatcher", WATCHER, "StatusNotifierItemRegistered", &(key.as_str(),));
    // refetch on NewIcon / NewTitle / NewStatus / ...
    let Ok(p) = zbus::blocking::Proxy::new(&conn, bus.clone(), path.clone(), ITEM) else { return };
    let Ok(sigs) = p.receive_all_signals() else { return };
    for _ in sigs {
        if !tray.lock().unwrap().items.iter().any(|i| i.key() == key) {
            return; // the app went away
        }
        // signals come in bursts; settle first
        std::thread::sleep(Duration::from_millis(40));
        if let Some(it) = fetch(&conn, &bus, &path) {
            upsert(&tray, &waker, it);
        }
    }
}

/// Start the watcher on the session bus. Returns false if another tray owns it.
pub fn start(tray: Shared, waker: Waker) -> Option<zbus::blocking::Connection> {
    let slot = Arc::new(Mutex::new(None));
    let w = Watcher { tray: tray.clone(), waker: waker.clone(), conn: slot.clone() };
    let conn = zbus::blocking::connection::Builder::session().ok()?.serve_at("/StatusNotifierWatcher", w).ok()?.build().ok()?;
    use zbus::fdo::RequestNameFlags as F;
    match conn.request_name_with_flags(WATCHER, F::DoNotQueue.into()) {
        Ok(zbus::fdo::RequestNameReply::PrimaryOwner) | Ok(zbus::fdo::RequestNameReply::AlreadyOwner) => {}
        _ => {
            eprintln!("cry-bar: another system tray is running; not showing tray icons");
            return None;
        }
    }
    *slot.lock().unwrap() = Some(conn.clone());
    // drop items whose app exits
    let c2 = conn.clone();
    std::thread::spawn(move || {
        let Ok(dbus) = zbus::blocking::fdo::DBusProxy::new(&c2) else { return };
        let Ok(changes) = dbus.receive_name_owner_changed() else { return };
        for ch in changes {
            let Ok(a) = ch.args() else { continue };
            if a.new_owner().is_none() {
                let gone = a.name().to_string();
                let mut t = tray.lock().unwrap();
                let before = t.items.len();
                t.items.retain(|i| i.bus != gone);
                if t.items.len() != before {
                    t.changed += 1;
                    drop(t);
                    let _ = c2.emit_signal(None::<&str>, "/StatusNotifierWatcher", WATCHER, "StatusNotifierItemUnregistered", &(gone.as_str(),));
                    waker.wake();
                }
            }
        }
    });
    Some(conn)
}

pub fn activate(conn: &zbus::blocking::Connection, it: &Item, method: &str, x: i32, y: i32) {
    let (conn, bus, path, method) = (conn.clone(), it.bus.clone(), it.path.clone(), method.to_string());
    std::thread::spawn(move || {
        let _ = conn.call_method(Some(bus.as_str()), path.as_str(), Some(ITEM), method.as_str(), &(x, y));
    });
}

pub fn scroll(conn: &zbus::blocking::Connection, it: &Item, delta: i32) {
    let (conn, bus, path) = (conn.clone(), it.bus.clone(), it.path.clone());
    std::thread::spawn(move || {
        let _ = conn.call_method(Some(bus.as_str()), path.as_str(), Some(ITEM), "Scroll", &(delta, "vertical"));
    });
}

fn prop<'a>(m: &'a HashMap<String, OwnedValue>, k: &str) -> Option<&'a Value<'static>> {
    m.get(k).map(|v| &**v)
}

fn node(id: i32, props: &HashMap<String, OwnedValue>, kids: &[OwnedValue]) -> MenuNode {
    let s = |k: &str| match prop(props, k) {
        Some(Value::Str(s)) => Some(s.to_string()),
        _ => None,
    };
    let b = |k: &str, d: bool| match prop(props, k) {
        Some(Value::Bool(v)) => *v,
        _ => d,
    };
    let label = s("label").unwrap_or_default();
    // "_File" → "File" ("__" is a literal underscore)
    let label = label.replace("__", "\u{0}").replace('_', "").replace('\u{0}', "_");
    let toggle = match s("toggle-type").as_deref() {
        Some("checkmark") | Some("radio") => Some(matches!(prop(props, "toggle-state"), Some(Value::I32(1)))),
        _ => None,
    };
    MenuNode {
        id,
        label,
        enabled: b("enabled", true),
        visible: b("visible", true),
        separator: s("type").as_deref() == Some("separator"),
        toggle,
        children: kids.iter().filter_map(|k| child(k)).collect(),
    }
}

fn child(v: &Value) -> Option<MenuNode> {
    // children are variants; tolerate apps that wrap them twice
    let mut v = v;
    while let Value::Value(inner) = v {
        v = &**inner;
    }
    let Value::Structure(s) = v else { return None };
    let f = s.fields();
    let id = match f.first()? {
        Value::I32(i) => *i,
        _ => return None,
    };
    let props: HashMap<String, OwnedValue> = match f.get(1)? {
        Value::Dict(d) => d.try_clone().ok()?.try_into().ok()?,
        _ => HashMap::new(),
    };
    let kids: Vec<OwnedValue> = match f.get(2)? {
        Value::Array(a) => a.iter().filter_map(|x| x.try_to_owned().ok()).collect(),
        _ => vec![],
    };
    Some(node(id, &props, &kids))
}

/// Fetch an app's menu (blocking; call from a thread).
pub fn get_menu(conn: &zbus::blocking::Connection, bus: &str, path: &str) -> Option<MenuNode> {
    let _ = conn.call_method(Some(bus), path, Some(MENU), "AboutToShow", &(0i32,));
    let reply = conn.call_method(Some(bus), path, Some(MENU), "GetLayout", &(0i32, -1i32, Vec::<String>::new())).ok()?;
    let (_rev, (id, props, kids)): (u32, (i32, HashMap<String, OwnedValue>, Vec<OwnedValue>)) = reply.body().deserialize().ok()?;
    Some(node(id, &props, &kids))
}

pub fn menu_click(conn: &zbus::blocking::Connection, bus: &str, path: &str, id: i32) {
    let (conn, bus, path) = (conn.clone(), bus.to_string(), path.to_string());
    std::thread::spawn(move || {
        let _ = conn.call_method(Some(bus.as_str()), path.as_str(), Some(MENU), "Event", &(id, "clicked", Value::from(0i32), 0u32));
    });
}
