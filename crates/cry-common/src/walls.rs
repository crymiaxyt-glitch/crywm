//! Wallpaper packs from github.com/dharmx/walls: listing, filtering, downloading.

use std::{
    io::Write,
    path::{Path, PathBuf},
    process::Command,
};

pub const REPO: &str = "dharmx/walls";

/// (category in the repo, description)
pub const PACKS: &[(&str, &str)] = &[
    ("minimal", "flat cartoon illustrations"),
    ("mountain", "peaks, fog, lakes"),
    ("nature", "forests, beaches, sky"),
    ("calm", "soft and cozy"),
    ("cold", "icy blues"),
    ("outrun", "neon synthwave"),
    ("retro", "vintage vibes"),
    ("anime", "anime scenery"),
    ("painting", "classic art"),
    ("pixel", "pixel art"),
    ("abstract", "colorful abstract"),
    ("architecture", "buildings & cities"),
    ("nord", "nord-colored"),
    ("gruvbox", "gruvbox-colored"),
    ("stalenhag", "Simon Stålenhag art"),
    ("monochrome", "black & white"),
];

const MAX_BYTES: u64 = 8 * 1024 * 1024;

pub fn wall_dir() -> PathBuf {
    let base = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".local/share"));
    base.join("crywm/wallpapers")
}

pub fn expand(p: &str) -> PathBuf {
    if let Some(rest) = p.strip_prefix("~/") {
        PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(rest)
    } else {
        PathBuf::from(p)
    }
}

fn is_image(p: &Path) -> bool {
    matches!(
        p.extension().and_then(|e| e.to_str()).map(|e| e.to_lowercase()).as_deref(),
        Some("jpg" | "jpeg" | "png" | "webp")
    )
}

/// A file, or every image in a directory (and its sub-directories), sorted.
/// Skip cartoony / novelty images (cats in cups, pens, logos...). The repo names
/// files after their content, so a word filter catches most of them.
pub fn is_novelty(p: &Path) -> bool {
    const BAD: &[&str] = &["cartoon", "drawing", "cat", "cats", "kitten", "dog", "pen", "note", "cup", "mug", "logo", "text", "emoji", "meme", "sticker", "doodle"];
    let name = p.file_stem().map(|s| s.to_string_lossy().to_lowercase()).unwrap_or_default();
    name.split(|c: char| !c.is_alphanumeric()).any(|w| BAD.contains(&w))
}

pub fn collect(path: &str) -> Vec<PathBuf> {
    if path.trim().is_empty() {
        return vec![];
    }
    let p = expand(path.trim());
    if p.is_file() {
        return vec![p];
    }
    let mut out = vec![];
    let mut stack = vec![p];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else if is_image(&p) && !is_novelty(&p) {
                out.push(p);
            }
        }
    }
    out.sort();
    out
}

/// Download up to `per_pack` images from each pack. Returns how many files are new.
pub fn download(packs: &[String], per_pack: usize) -> Result<usize, String> {
    if Command::new("curl").arg("--version").output().is_err() {
        return Err("curl is needed to download wallpapers".into());
    }
    let mut got = 0;
    for pack in packs {
        let dir = wall_dir().join(pack);
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        print!("    ↓ {pack:<13}");
        let _ = std::io::stdout().flush();
        let url = format!("https://api.github.com/repos/{REPO}/contents/{pack}");
        let out = Command::new("curl")
            .args(["-sfL", "-H", "Accept: application/vnd.github+json", "-H", "User-Agent: crywm", &url])
            .output()
            .map_err(|e| e.to_string())?;
        if !out.status.success() {
            println!(" ✗ could not list (GitHub rate limit or offline?)");
            continue;
        }
        let list: serde_json::Value = serde_json::from_slice(&out.stdout).map_err(|e| e.to_string())?;
        let files: Vec<(String, String)> = list
            .as_array()
            .map(|a| {
                a.iter()
                    .filter(|f| f["type"] == "file" && f["size"].as_u64().unwrap_or(u64::MAX) <= MAX_BYTES)
                    .filter_map(|f| Some((f["name"].as_str()?.to_string(), f["download_url"].as_str()?.to_string())))
                    .filter(|(n, _)| is_image(Path::new(n)) && !is_novelty(Path::new(n)))
                    .take(per_pack)
                    .collect()
            })
            .unwrap_or_default();
        let mut n = 0;
        for (name, url) in &files {
            let dest = dir.join(name);
            if dest.exists() {
                continue;
            }
            let tmp = dir.join(format!(".{name}.part"));
            let ok = Command::new("curl")
                .args(["-sfL", "-H", "User-Agent: crywm", "-o"])
                .arg(&tmp)
                .arg(url)
                .status()
                .map(|s| s.success())
                .unwrap_or(false);
            if ok && std::fs::rename(&tmp, &dest).is_ok() {
                n += 1;
                print!("▪");
                let _ = std::io::stdout().flush();
            } else {
                let _ = std::fs::remove_file(&tmp);
            }
        }
        println!(" {n} new ({} total)", collect(&dir.to_string_lossy()).len());
        got += n;
    }
    Ok(got)
}

