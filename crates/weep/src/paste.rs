//! Pasting files and pictures into pages, and file pickers through puddle.
//! Chromium here has no system clipboard or GTK dialogs, so weep does both:
//! Ctrl+V reads the clipboard itself (copied files, screenshots, text) and
//! hands files to the page as a real paste (or a drop if nobody takes it).
use std::{
    path::{Path, PathBuf},
    sync::mpsc::Sender,
    time::Duration,
};

/// at most this much gets pasted into a page
const LIMIT: usize = 64 << 20;

pub enum Got {
    Text(String),
    Files(Vec<(String, String, Vec<u8>)>),
    /// clipboard reading isn't available: use egui's text paste
    Unsupported,
    Nothing,
    TooBig,
}

pub fn mime_of(p: &Path) -> &'static str {
    match p.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase().as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "bmp" => "image/bmp",
        "avif" => "image/avif",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        "mkv" => "video/x-matroska",
        "mov" => "video/quicktime",
        "mp3" => "audio/mpeg",
        "ogg" | "opus" => "audio/ogg",
        "wav" => "audio/wav",
        "flac" => "audio/flac",
        "pdf" => "application/pdf",
        "zip" => "application/zip",
        "json" => "application/json",
        "txt" | "md" | "log" | "rs" | "py" | "sh" | "toml" | "c" | "h" | "js" | "ts" => "text/plain",
        "html" | "htm" => "text/html",
        _ => "application/octet-stream",
    }
}

/// Read the clipboard (blocking, run it off the UI thread).
pub fn read() -> Got {
    let Some(mut c) = cry_shell::clip::Clip::open() else { return Got::Unsupported };
    let t = Duration::from_secs(3);
    if c.has("text/uri-list") {
        let paths = c.read("text/uri-list", 1 << 20, t).map(|d| cry_shell::clip::uri_list(&d)).unwrap_or_default();
        let mut out = vec![];
        let mut total = 0;
        for p in paths.iter().filter(|p| p.is_file()) {
            let size = p.metadata().map(|m| m.len() as usize).unwrap_or(0);
            total += size;
            if total > LIMIT {
                return Got::TooBig;
            }
            if let Ok(b) = std::fs::read(p) {
                let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "file".into());
                out.push((name, mime_of(p).to_string(), b));
            }
        }
        if !out.is_empty() {
            return Got::Files(out);
        }
    }
    if let Some(m) = c.find("image/png").or_else(|| c.find("image/*")) {
        return match c.read(&m, LIMIT, t) {
            Some(b) => {
                let ext = m.trim_start_matches("image/").split(['+', ';']).next().unwrap_or("png").replace("jpeg", "jpg");
                Got::Files(vec![(format!("pasted.{ext}"), m, b)])
            }
            None => Got::TooBig,
        };
    }
    for m in ["text/plain;charset=utf-8", "UTF8_STRING", "text/plain", "TEXT", "STRING"] {
        if c.has(m) {
            if let Some(b) = c.read(m, 16 << 20, t) {
                return Got::Text(String::from_utf8_lossy(&b).into_owned());
            }
        }
    }
    Got::Nothing
}

fn b64(data: &[u8]) -> String {
    const A: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut s = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            if i <= c.len() {
                s.push(A[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                s.push('=');
            }
        }
    }
    s
}

fn js_str(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_else(|_| "\"\"".into())
}

/// JS that pastes `files` into the focused element: a real paste event first,
/// a file input gets them directly, otherwise they're dropped onto it.
pub fn js(files: &[(String, String, Vec<u8>)]) -> String {
    let list: Vec<String> = files.iter().map(|(n, m, b)| format!("[{},{},\"{}\"]", js_str(n), js_str(m), b64(b))).collect();
    format!(
        "(function(){{var L=[{}];var dt=new DataTransfer();\
         L.forEach(function(f){{var s=atob(f[2]);var u=new Uint8Array(s.length);for(var i=0;i<s.length;i++)u[i]=s.charCodeAt(i);\
         dt.items.add(new File([u],f[0],{{type:f[1]}}));}});\
         var t=document.activeElement;if(!t||t===document.body)t=document.querySelector('[contenteditable=true],textarea,input')||document.body;\
         if(t.tagName==='INPUT'&&t.type==='file'){{t.files=dt.files;t.dispatchEvent(new Event('change',{{bubbles:true}}));return;}}\
         var ev=new ClipboardEvent('paste',{{clipboardData:dt,bubbles:true,cancelable:true}});\
         if(!t.dispatchEvent(ev))return;\
         ['dragenter','dragover','drop'].forEach(function(k){{t.dispatchEvent(new DragEvent(k,{{dataTransfer:dt,bubbles:true,cancelable:true}}));}});\
         }})()",
        list.join(",")
    )
}

/// JS that pastes text like a real paste: a paste event first (sites that
/// handle it get it), then inserted at the caret if nobody took it.
pub fn js_text(text: &str) -> String {
    format!(
        "(function(){{var s={};var dt=new DataTransfer();dt.setData('text/plain',s);\
         var t=document.activeElement||document.body;\
         var ev=new ClipboardEvent('paste',{{clipboardData:dt,bubbles:true,cancelable:true}});\
         if(!t.dispatchEvent(ev))return;document.execCommand('insertText',false,s);}})()",
        js_str(text)
    )
}

/// What weep asks puddle for.
pub struct Ask {
    pub multiple: bool,
    pub folder: bool,
    pub save: bool,
    pub title: String,
    pub default: String,
    pub accept: Vec<String>,
}

fn puddle() -> PathBuf {
    std::env::current_exe().ok().map(|p| p.with_file_name("puddle")).filter(|p| p.is_file()).unwrap_or_else(|| "puddle".into())
}

pub fn args(a: &Ask) -> Vec<String> {
    let mut v = vec!["--pick".to_string()];
    if a.multiple {
        v.push("--multiple".into());
    }
    if a.folder {
        v.push("--folder".into());
    }
    let def = PathBuf::from(&a.default);
    let mut start = cry_common::sys::user_dir("DOWNLOAD", "Downloads");
    if !start.is_dir() {
        start = PathBuf::from(std::env::var("HOME").unwrap_or_default());
    }
    if a.save {
        let name = def.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "download".into());
        v.push("--save".into());
        v.push(name);
        if def.parent().is_some_and(|d| d.is_dir() && d.is_absolute()) {
            start = def.parent().unwrap().to_path_buf();
        }
    } else if def.is_dir() && def != PathBuf::from(std::env::var("HOME").unwrap_or_default()) {
        // Chromium's last-used folder; plain home means "no idea", so Downloads
        start = def.clone();
    }
    if !a.title.is_empty() {
        v.push("--title".into());
        v.push(a.title.clone());
    }
    let acc: Vec<&String> = a.accept.iter().filter(|x| !x.is_empty()).collect();
    if !acc.is_empty() {
        v.push("--accept".into());
        v.push(acc.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(","));
    }
    v.push(start.to_string_lossy().into_owned());
    v
}

/// Run puddle as a picker in the background; Some(paths) or None when cancelled.
pub fn pick(id: u64, a: Ask, tx: Sender<(u64, Option<Vec<String>>)>, ctx: egui::Context) {
    std::thread::spawn(move || {
        let out = std::process::Command::new(puddle()).args(args(&a)).stdin(std::process::Stdio::null()).output();
        let r = match out {
            Ok(o) if o.status.success() => {
                let v: Vec<String> = String::from_utf8_lossy(&o.stdout).lines().filter(|l| !l.is_empty()).map(String::from).collect();
                (!v.is_empty()).then_some(v)
            }
            _ => None,
        };
        let _ = tx.send((id, r));
        ctx.request_repaint();
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn base64_and_args() {
        assert_eq!(b64(b"hi!"), "aGkh");
        assert_eq!(b64(b"hi"), "aGk=");
        assert_eq!(b64(b"h"), "aA==");
        let a = args(&Ask { multiple: true, folder: false, save: false, title: String::new(), default: String::new(), accept: vec!["image/*".into(), ".png".into()] });
        assert!(a.contains(&"--multiple".to_string()) && a.contains(&"image/*,.png".to_string()));
        let s = args(&Ask { multiple: false, folder: false, save: true, title: "Save".into(), default: "/tmp/page.html".into(), accept: vec![] });
        assert_eq!(s[1..3], ["--save".to_string(), "page.html".to_string()]);
        assert_eq!(s.last().unwrap(), "/tmp");
        assert!(js(&[("a.png".into(), "image/png".into(), vec![1, 2, 3])]).contains("\"AQID\""));
    }
}
