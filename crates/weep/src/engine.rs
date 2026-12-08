//! The Chromium side: CEF handlers that feed one tab's state (pixels, title,
//! loading, cursor) and a queue of things the UI has to act on.

use cef::*;
use std::{
    cell::RefCell,
    collections::VecDeque,
    rc::Rc,
    sync::OnceLock,
    time::Duration,
};

pub static CTX: OnceLock<egui::Context> = OnceLock::new();

pub fn dbg(m: impl FnOnce() -> String) {
    static ON: OnceLock<bool> = OnceLock::new();
    if *ON.get_or_init(|| std::env::var_os("WEEP_DEBUG").is_some()) {
        eprintln!("weep: {}", m());
    }
}

fn repaint() {
    if let Some(c) = CTX.get() {
        c.request_repaint();
    }
}

pub fn s(v: Option<&CefString>) -> String {
    v.map(|s| s.to_string()).unwrap_or_default()
}

pub fn uf(v: &CefStringUserfree) -> String {
    CefString::from(v).to_string()
}

// ───────────── what a tab shows ─────────────

#[derive(Default)]
pub struct TabState {
    pub tex: Option<egui::TextureHandle>,
    pub tex_size: [usize; 2],
    /// <select> dropdowns etc.: where (physical px) and what
    pub popup_rect: Option<egui::Rect>,
    pub popup_tex: Option<egui::TextureHandle>,
    /// page size in points, and points → pixels
    pub size: (i32, i32),
    pub scale: f32,
    pub title: String,
    pub url: String,
    pub loading: bool,
    pub progress: f64,
    pub can_back: bool,
    pub can_fwd: bool,
    pub cursor: egui::CursorIcon,
    pub fullscreen: bool,
    /// Chromium has drawn this page at least once
    pub painted: bool,
    /// link under the mouse
    pub status: String,
    pub error: Option<String>,
    pub closed: bool,
    /// the page's favicon links (newest list), and whether weep fetched them yet
    pub favicons: Vec<String>,
    pub favicons_new: bool,
}

pub type Shared = Rc<RefCell<TabState>>;

// ───────────── things for the UI ─────────────

pub enum Ev {
    /// open in a new tab (window.open, target=_blank, middle click…)
    Open { url: String, foreground: bool },
    /// text to put on the Wayland clipboard
    Copy(String),
    Dialog(Dialog),
    /// a page wants files (an <input type=file>, a save dialog)
    Files(FileAsk),
    Menu(Menu),
    Download { id: u32, name: String, path: String, percent: i32, done: bool, failed: bool },
    /// a favicon Chromium downloaded for a page
    Icon { page: String, img: image::RgbaImage },
}

pub struct Dialog {
    pub kind: i32, // 0 alert, 1 confirm, 2 prompt, 3 leave page
    pub origin: String,
    pub text: String,
    pub input: String,
    pub cb: JsdialogCallback,
}

pub struct FileAsk {
    pub multiple: bool,
    pub folder: bool,
    pub save: bool,
    pub title: String,
    pub default: String,
    /// "image/*", ".png"…
    pub accept: Vec<String>,
    pub cb: FileDialogCallback,
}

fn list(l: Option<&mut CefStringList>) -> Vec<String> {
    match l {
        Some(l) => {
            let raw: *mut cef::sys::_cef_string_list_t = l.into();
            CefStringList::from(raw).into_iter().collect()
        }
        None => vec![],
    }
}

pub struct Menu {
    pub tab: Shared,
    pub pos: egui::Pos2,
    pub items: Vec<(i32, String, bool)>,
    pub link: String,
    pub selection: String,
    pub image: String,
    pub editable: bool,
    pub cb: RunContextMenuCallback,
}

thread_local! {
    pub static EVENTS: RefCell<VecDeque<Ev>> = RefCell::new(VecDeque::new());
}

pub fn push(e: Ev) {
    EVENTS.with(|q| q.borrow_mut().push_back(e));
    repaint();
}

// ───────────── pixels ─────────────

fn bgra_region(buf: &[u8], w: usize, x: usize, y: usize, rw: usize, rh: usize) -> egui::ColorImage {
    let mut out = Vec::with_capacity(rw * rh * 4);
    for row in y..y + rh {
        let start = (row * w + x) * 4;
        for px in buf[start..start + rw * 4].chunks_exact(4) {
            out.extend_from_slice(&[px[2], px[1], px[0], px[3]]);
        }
    }
    egui::ColorImage::from_rgba_premultiplied([rw, rh], &out)
}

const TEX: egui::TextureOptions = egui::TextureOptions::NEAREST;

wrap_render_handler! {
    pub struct Render { st: Shared }
    impl RenderHandler {
        fn view_rect(&self, _b: Option<&mut Browser>, rect: Option<&mut Rect>) {
            if let Some(r) = rect {
                let st = self.st.borrow();
                r.x = 0;
                r.y = 0;
                r.width = st.size.0.max(1);
                r.height = st.size.1.max(1);
            }
        }
        fn screen_info(&self, _b: Option<&mut Browser>, info: Option<&mut ScreenInfo>) -> ::std::os::raw::c_int {
            let Some(info) = info else { return 0 };
            info.device_scale_factor = self.st.borrow().scale.max(0.5);
            1
        }
        fn on_popup_show(&self, _b: Option<&mut Browser>, show: ::std::os::raw::c_int) {
            if show == 0 {
                let mut st = self.st.borrow_mut();
                st.popup_rect = None;
                st.popup_tex = None;
                repaint();
            }
        }
        fn on_popup_size(&self, _b: Option<&mut Browser>, rect: Option<&Rect>) {
            if let Some(r) = rect {
                let mut st = self.st.borrow_mut();
                let k = st.scale;
                st.popup_rect = Some(egui::Rect::from_min_size(
                    egui::pos2(r.x as f32 * k, r.y as f32 * k),
                    egui::vec2(r.width as f32 * k, r.height as f32 * k),
                ));
            }
        }
        fn on_paint(&self, _b: Option<&mut Browser>, type_: PaintElementType, dirty: Option<&[Rect]>, buffer: *const u8, width: ::std::os::raw::c_int, height: ::std::os::raw::c_int) {
            if buffer.is_null() || width <= 0 || height <= 0 {
                return;
            }
            dbg(|| format!("paint {type_:?} {width}x{height} dirty {}", dirty.map(|d| d.len()).unwrap_or(0)));
            if type_ == PaintElementType::VIEW {
                self.st.borrow_mut().painted = true;
            }
            let Some(ctx) = CTX.get() else { return };
            let (w, h) = (width as usize, height as usize);
            let buf = unsafe { std::slice::from_raw_parts(buffer, w * h * 4) };
            let mut st = self.st.borrow_mut();
            if type_ == PaintElementType::POPUP {
                let img = bgra_region(buf, w, 0, 0, w, h);
                match &mut st.popup_tex {
                    Some(t) => t.set(img, TEX),
                    None => st.popup_tex = Some(ctx.load_texture("weep-popup", img, TEX)),
                }
            } else if st.tex.is_none() || st.tex_size != [w, h] {
                let img = bgra_region(buf, w, 0, 0, w, h);
                match &mut st.tex {
                    Some(t) => t.set(img, TEX),
                    None => st.tex = Some(ctx.load_texture("weep-page", img, TEX)),
                }
                st.tex_size = [w, h];
            } else if let Some(t) = &mut st.tex {
                // only what changed
                for r in dirty.unwrap_or(&[]) {
                    let x = (r.x.max(0) as usize).min(w);
                    let y = (r.y.max(0) as usize).min(h);
                    let rw = (r.width.max(0) as usize).min(w - x);
                    let rh = (r.height.max(0) as usize).min(h - y);
                    if rw == 0 || rh == 0 {
                        continue;
                    }
                    t.set_partial([x, y], bgra_region(buf, w, x, y, rw, rh), TEX);
                }
            }
            drop(st);
            repaint();
        }
    }
}

// ───────────── title, address, cursor ─────────────

fn cursor_icon(t: CursorType) -> egui::CursorIcon {
    use egui::CursorIcon as C;
    match t {
        CursorType::HAND => C::PointingHand,
        CursorType::IBEAM => C::Text,
        CursorType::VERTICALTEXT => C::VerticalText,
        CursorType::CROSS => C::Crosshair,
        CursorType::WAIT => C::Wait,
        CursorType::PROGRESS => C::Progress,
        CursorType::HELP => C::Help,
        CursorType::MOVE => C::Move,
        CursorType::GRAB => C::Grab,
        CursorType::GRABBING => C::Grabbing,
        CursorType::NOTALLOWED | CursorType::NODROP => C::NotAllowed,
        CursorType::COPY => C::Copy,
        CursorType::ALIAS => C::Alias,
        CursorType::CELL => C::Cell,
        CursorType::CONTEXTMENU => C::ContextMenu,
        CursorType::ZOOMIN => C::ZoomIn,
        CursorType::ZOOMOUT => C::ZoomOut,
        CursorType::NONE => C::None,
        CursorType::EASTRESIZE => C::ResizeEast,
        CursorType::WESTRESIZE => C::ResizeWest,
        CursorType::NORTHRESIZE => C::ResizeNorth,
        CursorType::SOUTHRESIZE => C::ResizeSouth,
        CursorType::NORTHEASTRESIZE => C::ResizeNorthEast,
        CursorType::NORTHWESTRESIZE => C::ResizeNorthWest,
        CursorType::SOUTHEASTRESIZE => C::ResizeSouthEast,
        CursorType::SOUTHWESTRESIZE => C::ResizeSouthWest,
        CursorType::EASTWESTRESIZE | CursorType::COLUMNRESIZE => C::ResizeHorizontal,
        CursorType::NORTHSOUTHRESIZE | CursorType::ROWRESIZE => C::ResizeVertical,
        CursorType::NORTHEASTSOUTHWESTRESIZE => C::ResizeNeSw,
        CursorType::NORTHWESTSOUTHEASTRESIZE => C::ResizeNwSe,
        _ => C::Default,
    }
}

/// Marker the copy helper script prints: the page's selection follows it.
pub const COPY_MARK: &str = "\u{1}weep-copy\u{1}";

wrap_display_handler! {
    pub struct Display { st: Shared }
    impl DisplayHandler {
        fn on_address_change(&self, _b: Option<&mut Browser>, frame: Option<&mut Frame>, url: Option<&CefString>) {
            dbg(|| format!("address {}", s(url)));
            if frame.is_some_and(|f| f.is_main() == 1) {
                self.st.borrow_mut().url = s(url);
                repaint();
            }
        }
        fn on_title_change(&self, _b: Option<&mut Browser>, title: Option<&CefString>) {
            dbg(|| format!("title {}", s(title)));
            self.st.borrow_mut().title = s(title);
            repaint();
        }
        fn on_favicon_urlchange(&self, _b: Option<&mut Browser>, urls: Option<&mut CefStringList>) {
            let Some(urls) = urls else { return };
            let v: Vec<String> = urls.clone().into_iter().map(|u| u.to_string()).filter(|u| u.starts_with("https://") || u.starts_with("http://") || u.starts_with("data:image/png")).collect();
            let mut st = self.st.borrow_mut();
            if st.favicons != v {
                st.favicons = v;
                st.favicons_new = true;
                drop(st);
                repaint();
            }
        }
        fn on_fullscreen_mode_change(&self, _b: Option<&mut Browser>, fullscreen: ::std::os::raw::c_int) {
            self.st.borrow_mut().fullscreen = fullscreen != 0;
            repaint();
        }
        fn on_status_message(&self, _b: Option<&mut Browser>, value: Option<&CefString>) {
            self.st.borrow_mut().status = s(value);
            repaint();
        }
        fn on_loading_progress_change(&self, _b: Option<&mut Browser>, progress: f64) {
            self.st.borrow_mut().progress = progress;
            repaint();
        }
        fn on_cursor_change(&self, _b: Option<&mut Browser>, _c: ::std::os::raw::c_ulong, type_: CursorType, _i: Option<&CursorInfo>) -> ::std::os::raw::c_int {
            self.st.borrow_mut().cursor = cursor_icon(type_);
            1
        }
        fn on_console_message(&self, _b: Option<&mut Browser>, _l: LogSeverity, message: Option<&CefString>, _src: Option<&CefString>, _line: ::std::os::raw::c_int) -> ::std::os::raw::c_int {
            let m = s(message);
            if let Some(text) = m.strip_prefix(COPY_MARK) {
                push(Ev::Copy(text.to_string()));
                return 1;
            }
            // pages' console output isn't ours to print
            1
        }
    }
}

wrap_load_handler! {
    pub struct Load { st: Shared }
    impl LoadHandler {
        fn on_loading_state_change(&self, _b: Option<&mut Browser>, is_loading: ::std::os::raw::c_int, can_go_back: ::std::os::raw::c_int, can_go_forward: ::std::os::raw::c_int) {
            dbg(|| format!("loading {is_loading}"));
            let mut st = self.st.borrow_mut();
            st.loading = is_loading != 0;
            st.can_back = can_go_back != 0;
            st.can_fwd = can_go_forward != 0;
            if st.loading {
                st.error = None;
            }
            drop(st);
            repaint();
        }
        fn on_load_start(&self, _b: Option<&mut Browser>, _f: Option<&mut Frame>, _t: TransitionType) {
            dbg(|| "load_start".into());
        }
        fn on_load_end(&self, _b: Option<&mut Browser>, _f: Option<&mut Frame>, code: ::std::os::raw::c_int) {
            dbg(|| format!("load_end {code}"));
        }
        fn on_load_error(&self, _b: Option<&mut Browser>, frame: Option<&mut Frame>, error_code: Errorcode, error_text: Option<&CefString>, failed_url: Option<&CefString>) {
            // -3 = ERR_ABORTED (user stopped / navigated away): not an error
            dbg(|| format!("load_error {:?} {}", error_code, s(error_text)));
            if frame.is_some_and(|f| f.is_main() == 1) && error_code != Errorcode::from(sys::cef_errorcode_t::ERR_ABORTED) {
                self.st.borrow_mut().error = Some(format!("{} — {}", s(error_text), s(failed_url)));
                repaint();
            }
        }
    }
}

// ───────────── popups become tabs; closing ─────────────

wrap_life_span_handler! {
    pub struct Life { st: Shared }
    impl LifeSpanHandler {
        fn on_before_popup(&self, _b: Option<&mut Browser>, _f: Option<&mut Frame>, _id: ::std::os::raw::c_int, target_url: Option<&CefString>, _name: Option<&CefString>, disposition: WindowOpenDisposition, _gesture: ::std::os::raw::c_int, _feat: Option<&PopupFeatures>, _wi: Option<&mut WindowInfo>, _client: Option<&mut Option<Client>>, _bs: Option<&mut BrowserSettings>, _extra: Option<&mut Option<DictionaryValue>>, _nojs: Option<&mut ::std::os::raw::c_int>) -> ::std::os::raw::c_int {
            let url = s(target_url);
            if !url.is_empty() {
                push(Ev::Open { url, foreground: disposition != WindowOpenDisposition::NEW_BACKGROUND_TAB });
            }
            1 // we never open real popup windows
        }
        fn on_before_close(&self, _b: Option<&mut Browser>) {
            self.st.borrow_mut().closed = true;
            repaint();
        }
    }
}

wrap_request_handler! {
    pub struct Requests {}
    impl RequestHandler {
        fn on_open_urlfrom_tab(&self, _b: Option<&mut Browser>, _f: Option<&mut Frame>, target_url: Option<&CefString>, disposition: WindowOpenDisposition, _g: ::std::os::raw::c_int) -> ::std::os::raw::c_int {
            // ctrl/middle click on a link
            push(Ev::Open { url: s(target_url), foreground: disposition == WindowOpenDisposition::NEW_FOREGROUND_TAB });
            1
        }
        fn resource_request_handler(&self, _b: Option<&mut Browser>, _f: Option<&mut Frame>, _r: Option<&mut Request>, _nav: ::std::os::raw::c_int, _dl: ::std::os::raw::c_int, _init: Option<&CefString>, _disable: Option<&mut ::std::os::raw::c_int>) -> Option<ResourceRequestHandler> {
            Some(crate::block::Blocker::new())
        }
    }
}

// ───────────── downloads → ~/Downloads ─────────────

pub fn downloads_dir() -> std::path::PathBuf {
    let home = std::path::PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
    // XDG user dir if set, else ~/Downloads
    let ud = std::fs::read_to_string(home.join(".config/user-dirs.dirs")).unwrap_or_default();
    for l in ud.lines() {
        if let Some(v) = l.strip_prefix("XDG_DOWNLOAD_DIR=") {
            let v = v.trim_matches('"').replace("$HOME", &home.to_string_lossy());
            return v.into();
        }
    }
    home.join("Downloads")
}

fn free_name(dir: &std::path::Path, name: &str) -> std::path::PathBuf {
    let name: String = name.chars().map(|c| if c == '/' || c == '\0' { '_' } else { c }).collect();
    let name = if name.is_empty() { "download".to_string() } else { name };
    let p = dir.join(&name);
    if !p.exists() {
        return p;
    }
    let (stem, ext) = match name.rsplit_once('.') {
        Some((a, b)) if !a.is_empty() => (a.to_string(), format!(".{b}")),
        _ => (name.clone(), String::new()),
    };
    (1..).map(|i| dir.join(format!("{stem} ({i}){ext}"))).find(|p| !p.exists()).unwrap()
}

wrap_download_handler! {
    pub struct Downloads {}
    impl DownloadHandler {
        fn on_before_download(&self, _b: Option<&mut Browser>, item: Option<&mut DownloadItem>, suggested_name: Option<&CefString>, callback: Option<&mut BeforeDownloadCallback>) -> ::std::os::raw::c_int {
            let dir = downloads_dir();
            let _ = std::fs::create_dir_all(&dir);
            let path = free_name(&dir, &s(suggested_name));
            if let Some(cb) = callback {
                cb.cont(Some(&path.to_string_lossy().as_ref().into()), 0);
            }
            if let Some(it) = item {
                push(Ev::Download { id: it.id(), name: path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(), path: path.to_string_lossy().into_owned(), percent: 0, done: false, failed: false });
            }
            1
        }
        fn on_download_updated(&self, _b: Option<&mut Browser>, item: Option<&mut DownloadItem>, _cb: Option<&mut DownloadItemCallback>) {
            let Some(it) = item else { return };
            let path = uf(&it.full_path());
            let name = std::path::Path::new(&path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            push(Ev::Download { id: it.id(), name, path, percent: it.percent_complete(), done: it.is_complete() == 1, failed: it.is_canceled() == 1 || it.is_interrupted() == 1 });
        }
    }
}

// ───────────── alert / confirm / prompt ─────────────

wrap_jsdialog_handler! {
    pub struct Dialogs {}
    impl JsdialogHandler {
        fn on_jsdialog(&self, _b: Option<&mut Browser>, origin_url: Option<&CefString>, dialog_type: JsdialogType, message_text: Option<&CefString>, default_prompt_text: Option<&CefString>, callback: Option<&mut JsdialogCallback>, _suppress: Option<&mut ::std::os::raw::c_int>) -> ::std::os::raw::c_int {
            let Some(cb) = callback else { return 0 };
            let kind = if dialog_type == JsdialogType::CONFIRM { 1 } else if dialog_type == JsdialogType::PROMPT { 2 } else { 0 };
            push(Ev::Dialog(Dialog { kind, origin: s(origin_url), text: s(message_text), input: s(default_prompt_text), cb: cb.clone() }));
            1
        }
        fn on_before_unload_dialog(&self, _b: Option<&mut Browser>, message_text: Option<&CefString>, _reload: ::std::os::raw::c_int, callback: Option<&mut JsdialogCallback>) -> ::std::os::raw::c_int {
            let Some(cb) = callback else { return 0 };
            push(Ev::Dialog(Dialog { kind: 3, origin: String::new(), text: s(message_text), input: String::new(), cb: cb.clone() }));
            1
        }
    }
}

// ───────────── file pickers (puddle does them) ─────────────

wrap_dialog_handler! {
    pub struct Pickers {}
    impl DialogHandler {
        fn on_file_dialog(&self, _b: Option<&mut Browser>, mode: FileDialogMode, title: Option<&CefString>, default_file_path: Option<&CefString>, accept_filters: Option<&mut CefStringList>, accept_extensions: Option<&mut CefStringList>, _accept_descriptions: Option<&mut CefStringList>, callback: Option<&mut FileDialogCallback>) -> ::std::os::raw::c_int {
            let Some(cb) = callback else { return 0 };
            let mut accept = list(accept_filters);
            accept.extend(list(accept_extensions));
            accept.sort();
            accept.dedup();
            push(Ev::Files(FileAsk {
                multiple: mode == FileDialogMode::OPEN_MULTIPLE,
                folder: mode == FileDialogMode::OPEN_FOLDER,
                save: mode == FileDialogMode::SAVE,
                title: s(title),
                default: s(default_file_path),
                accept,
                cb: cb.clone(),
            }));
            1
        }
    }
}

// ───────────── right-click menu (drawn by us) ─────────────

wrap_context_menu_handler! {
    pub struct Menus { st: Shared }
    impl ContextMenuHandler {
        fn run_context_menu(&self, _b: Option<&mut Browser>, _f: Option<&mut Frame>, params: Option<&mut ContextMenuParams>, model: Option<&mut MenuModel>, callback: Option<&mut RunContextMenuCallback>) -> ::std::os::raw::c_int {
            let (Some(p), Some(m), Some(cb)) = (params, model, callback) else { return 0 };
            let mut items = vec![];
            for i in 0..m.count() {
                let label = uf(&m.label_at(i)).replace('&', "");
                let id = m.command_id_at(i);
                if label.is_empty() {
                    items.push((-1, String::new(), false));
                } else {
                    items.push((id, label, m.is_enabled_at(i) == 1));
                }
            }
            let k = self.st.borrow().scale.max(0.5);
            push(Ev::Menu(Menu {
                tab: self.st.clone(),
                pos: egui::pos2(p.xcoord() as f32 / k * k, p.ycoord() as f32),
                items,
                link: uf(&p.link_url()),
                selection: uf(&p.selection_text()),
                image: if p.has_image_contents() == 1 { uf(&p.source_url()) } else { String::new() },
                editable: p.is_editable() == 1,
                cb: cb.clone(),
            }));
            1
        }
    }
}

// ───────────── one client per tab ─────────────

wrap_client! {
    pub struct TabClient {
        render: RenderHandler,
        display: DisplayHandler,
        load: LoadHandler,
        life: LifeSpanHandler,
        requests: RequestHandler,
        downloads: DownloadHandler,
        dialogs: JsdialogHandler,
        menus: ContextMenuHandler,
        pickers: DialogHandler,
    }
    impl Client {
        fn render_handler(&self) -> Option<RenderHandler> { Some(self.render.clone()) }
        fn display_handler(&self) -> Option<DisplayHandler> { Some(self.display.clone()) }
        fn load_handler(&self) -> Option<LoadHandler> { Some(self.load.clone()) }
        fn life_span_handler(&self) -> Option<LifeSpanHandler> { Some(self.life.clone()) }
        fn request_handler(&self) -> Option<RequestHandler> { Some(self.requests.clone()) }
        fn download_handler(&self) -> Option<DownloadHandler> { Some(self.downloads.clone()) }
        fn jsdialog_handler(&self) -> Option<JsdialogHandler> { Some(self.dialogs.clone()) }
        fn context_menu_handler(&self) -> Option<ContextMenuHandler> { Some(self.menus.clone()) }
        fn dialog_handler(&self) -> Option<DialogHandler> { Some(self.pickers.clone()) }
    }
}

wrap_download_image_callback! {
    pub struct IconDone { page: String }
    impl DownloadImageCallback {
        fn on_download_image_finished(&self, _url: Option<&CefString>, _status: ::std::os::raw::c_int, image: Option<&mut Image>) {
            if let Some(img) = image.and_then(|i| crate::icons::from_cef(i)) {
                push(Ev::Icon { page: self.page.clone(), img });
            }
        }
    }
}

/// Ask Chromium for a page's favicon (comes from its cache: it already loaded it).
pub fn fetch_favicon(b: &Browser, page: &str, icon_url: &str) {
    if let Some(h) = b.host() {
        let mut cb = IconDone::new(page.to_string());
        h.download_image(Some(&icon_url.into()), 1, 64, 0, Some(&mut cb));
    }
}

/// Start a page in a new off-screen browser (private: in the throwaway context).
pub fn create(st: &Shared, url: &str) -> Option<Browser> {
    create_in(st, url, false)
}

pub fn create_in(st: &Shared, url: &str, private: bool) -> Option<Browser> {
    let wi = WindowInfo { windowless_rendering_enabled: 1, ..Default::default() };
    let bs = BrowserSettings { windowless_frame_rate: 60, background_color: 0xff16161a, ..Default::default() };
    let mut client = TabClient::new(
        Render::new(st.clone()),
        Display::new(st.clone()),
        Load::new(st.clone()),
        Life::new(st.clone()),
        Requests::new(),
        Downloads::new(),
        Dialogs::new(),
        Menus::new(st.clone()),
        Pickers::new(),
    );
    let mut rc = if private { crate::privacy::private_context() } else { None };
    browser_host_create_browser_sync(Some(&wi), Some(&mut client), Some(&url.into()), Some(&bs), None, rc.as_mut())
}

// ───────────── the app: flags, message pump, second launch ─────────────

wrap_browser_process_handler! {
    pub struct Process {}
    impl BrowserProcessHandler {
        fn on_context_initialized(&self) {
            crate::privacy::apply_prefs();
        }
        fn on_schedule_message_pump_work(&self, delay_ms: i64) {
            if let Some(c) = CTX.get() {
                c.request_repaint_after(Duration::from_millis(delay_ms.clamp(0, 1000) as u64));
            }
        }
        fn on_already_running_app_relaunch(&self, command_line: Option<&mut CommandLine>, _cwd: Option<&CefString>) -> ::std::os::raw::c_int {
            // `weep URL` while weep is open: a new tab here
            let mut any = false;
            if let Some(cl) = command_line {
                let mut args = CefStringList::new();
                cl.arguments(Some(&mut args));
                for a in args.into_iter() {
                    // ":settings" & co. are handled by the UI, not turned into a search
                    let url = if a.starts_with(':') { a } else { crate::ui::to_url(&a) };
                    push(Ev::Open { url, foreground: true });
                    any = true;
                }
            }
            if !any {
                push(Ev::Open { url: String::new(), foreground: true });
            }
            1
        }
    }
}

wrap_app! {
    pub struct WeepApp {}
    impl App {
        fn on_before_command_line_processing(&self, process_type: Option<&CefStringUtf16>, cl: Option<&mut CommandLine>) {
            let Some(cl) = cl else { return };
            if process_type.is_some_and(|p| !p.to_string().is_empty()) {
                return;
            }
            for f in crate::privacy::switches() {
                let f = f.trim_start_matches("--");
                match f.split_once('=') {
                    Some((k, v)) => cl.append_switch_with_value(Some(&k.into()), Some(&v.into())),
                    None => cl.append_switch(Some(&f.into())),
                }
            }
        }
        fn browser_process_handler(&self) -> Option<BrowserProcessHandler> {
            Some(Process::new())
        }
    }
}
