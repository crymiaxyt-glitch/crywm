//! Wallpapers are decoded and scaled off the main thread so the compositor never stutters.

use std::path::PathBuf;

use smithay::reexports::calloop::channel::Sender;

pub use cry_common::walls::*;

pub struct Loaded {
    pub output: String,
    pub w: i32,
    pub h: i32,
    pub rgba: Vec<u8>,
}

/// Decode + scale-to-fill on a worker thread.
pub fn load_async(tx: Sender<Result<Loaded, String>>, path: PathBuf, output: String, w: i32, h: i32) {
    std::thread::spawn(move || {
        let res = (|| {
            let img = image::ImageReader::open(&path)
                .map_err(|e| e.to_string())?
                .with_guessed_format()
                .map_err(|e| e.to_string())?
                .decode()
                .map_err(|e| format!("{}: {e}", path.display()))?;
            let img = img.resize_to_fill(w.max(1) as u32, h.max(1) as u32, image::imageops::FilterType::Triangle);
            Ok(Loaded { output, w, h, rgba: img.to_rgba8().into_raw() })
        })();
        let _ = tx.send(res);
    });
}
