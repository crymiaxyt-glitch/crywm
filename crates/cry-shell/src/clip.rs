//! Read the clipboard in any format (files, images, text) through the
//! wlr-data-control protocol — what wl-paste does, without needing wl-paste.
use std::{io::Read, os::fd::AsFd, time::Duration};
use wayland_client::{
    event_created_child,
    protocol::{wl_registry, wl_seat},
    Connection, Dispatch, Proxy, QueueHandle,
};
use wayland_protocols_wlr::data_control::v1::client::{
    zwlr_data_control_device_v1::{self as dev, ZwlrDataControlDeviceV1},
    zwlr_data_control_manager_v1::ZwlrDataControlManagerV1,
    zwlr_data_control_offer_v1::{self as offer, ZwlrDataControlOfferV1},
};

#[derive(Default)]
struct St {
    seat: Option<wl_seat::WlSeat>,
    mgr: Option<ZwlrDataControlManagerV1>,
    /// offers seen so far with their types
    offers: Vec<(ZwlrDataControlOfferV1, Vec<String>)>,
    selection: Option<ZwlrDataControlOfferV1>,
    got_selection: bool,
}

impl Dispatch<wl_registry::WlRegistry, ()> for St {
    fn event(s: &mut Self, reg: &wl_registry::WlRegistry, ev: wl_registry::Event, _: &(), _: &Connection, qh: &QueueHandle<Self>) {
        if let wl_registry::Event::Global { name, interface, version } = ev {
            match interface.as_str() {
                "wl_seat" if s.seat.is_none() => s.seat = Some(reg.bind(name, version.min(5), qh, ())),
                "zwlr_data_control_manager_v1" => s.mgr = Some(reg.bind(name, version.min(2), qh, ())),
                _ => {}
            }
        }
    }
}
impl Dispatch<wl_seat::WlSeat, ()> for St {
    fn event(_: &mut Self, _: &wl_seat::WlSeat, _: wl_seat::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}
impl Dispatch<ZwlrDataControlManagerV1, ()> for St {
    fn event(_: &mut Self, _: &ZwlrDataControlManagerV1, _: <ZwlrDataControlManagerV1 as Proxy>::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}
impl Dispatch<ZwlrDataControlDeviceV1, ()> for St {
    fn event(s: &mut Self, _: &ZwlrDataControlDeviceV1, ev: dev::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match ev {
            dev::Event::DataOffer { id } => s.offers.push((id, vec![])),
            dev::Event::Selection { id } => {
                s.selection = id;
                s.got_selection = true;
            }
            _ => {}
        }
    }
    event_created_child!(St, ZwlrDataControlDeviceV1, [
        dev::EVT_DATA_OFFER_OPCODE => (ZwlrDataControlOfferV1, ()),
    ]);
}
impl Dispatch<ZwlrDataControlOfferV1, ()> for St {
    fn event(s: &mut Self, o: &ZwlrDataControlOfferV1, ev: offer::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let offer::Event::Offer { mime_type } = ev {
            if let Some(e) = s.offers.iter_mut().find(|(x, _)| x == o) {
                e.1.push(mime_type);
            }
        }
    }
}

/// The current clipboard: its types, and a way to fetch one.
pub struct Clip {
    conn: Connection,
    queue: wayland_client::EventQueue<St>,
    st: St,
    pub types: Vec<String>,
}

impl Clip {
    /// None when there's no compositor support or the clipboard is empty.
    pub fn open() -> Option<Clip> {
        let conn = Connection::connect_to_env().ok()?;
        let mut queue = conn.new_event_queue();
        let qh = queue.handle();
        conn.display().get_registry(&qh, ());
        let mut st = St::default();
        queue.roundtrip(&mut st).ok()?;
        let (seat, mgr) = (st.seat.clone()?, st.mgr.clone()?);
        let _device = mgr.get_data_device(&seat, &qh, ());
        for _ in 0..3 {
            queue.roundtrip(&mut st).ok()?;
            if st.got_selection {
                break;
            }
        }
        let sel = st.selection.clone()?;
        let types = st.offers.iter().find(|(o, _)| *o == sel).map(|(_, t)| t.clone()).unwrap_or_default();
        Some(Clip { conn, queue, st, types })
    }

    pub fn has(&self, mime: &str) -> bool {
        self.types.iter().any(|t| t == mime)
    }

    /// The first type in `types` that matches `want` ("image/*" works).
    pub fn find(&self, want: &str) -> Option<String> {
        match want.strip_suffix("/*") {
            Some(pre) => self.types.iter().find(|t| t.starts_with(pre) && t.as_bytes().get(pre.len()) == Some(&b'/')).cloned(),
            None => self.types.iter().find(|t| *t == want).cloned(),
        }
    }

    /// Fetch the clipboard as `mime` (gives up after `timeout`, max `limit` bytes).
    pub fn read(&mut self, mime: &str, limit: usize, timeout: Duration) -> Option<Vec<u8>> {
        let sel = self.st.selection.clone()?;
        let (mut r, w) = std::io::pipe().ok()?;
        sel.receive(mime.into(), w.as_fd());
        drop(w);
        self.conn.flush().ok()?;
        let _ = self.queue.roundtrip(&mut self.st);
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut buf = vec![];
            let ok = (&mut r).take(limit as u64 + 1).read_to_end(&mut buf).is_ok();
            let _ = tx.send(ok.then_some(buf));
        });
        rx.recv_timeout(timeout).ok().flatten().filter(|b| b.len() <= limit)
    }
}

/// file:// lines of a text/uri-list → paths
pub fn uri_list(data: &[u8]) -> Vec<std::path::PathBuf> {
    String::from_utf8_lossy(data)
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .filter_map(|l| l.strip_prefix("file://"))
        .map(|p| {
            // file://host/path → /path; percent-decoding
            let p = if p.starts_with('/') { p } else { p.find('/').map(|i| &p[i..]).unwrap_or(p) };
            let b = p.as_bytes();
            let mut out = vec![];
            let mut i = 0;
            while i < b.len() {
                if b[i] == b'%' && i + 2 < b.len() {
                    if let Ok(v) = u8::from_str_radix(std::str::from_utf8(&b[i + 1..i + 3]).unwrap_or("zz"), 16) {
                        out.push(v);
                        i += 3;
                        continue;
                    }
                }
                out.push(b[i]);
                i += 1;
            }
            std::path::PathBuf::from(String::from_utf8_lossy(&out).into_owned())
        })
        .collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn uris() {
        let v = super::uri_list(b"# c\r\nfile:///home/a/my%20file.png\r\nfile://host/tmp/x\r\nhttp://nope\r\n");
        assert_eq!(v, vec![std::path::PathBuf::from("/home/a/my file.png"), "/tmp/x".into()]);
    }
}
