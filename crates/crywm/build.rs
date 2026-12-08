//! Remember which commit and GitHub repo this build came from, for updates.
use std::process::Command;

fn git(args: &[&str]) -> String {
    Command::new("git")
        .args(args)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default()
}

/// "https://github.com/a/b.git" or "git@github.com:a/b.git" → "a/b"
fn github_repo(url: &str) -> String {
    let rest = url
        .strip_prefix("https://github.com/")
        .or_else(|| url.strip_prefix("git@github.com:"))
        .or_else(|| url.strip_prefix("ssh://git@github.com/"))
        .unwrap_or("");
    rest.trim_end_matches('/').trim_end_matches(".git").to_string()
}

fn main() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let root = root.canonicalize().unwrap_or(root);
    // only files that exist: a missing one makes cargo rerun this every build
    for f in [".git/HEAD", ".git/refs/heads", ".git/packed-refs"] {
        let p = root.join(f);
        if p.exists() {
            println!("cargo:rerun-if-changed={}", p.display());
        }
    }
    println!("cargo:rustc-env=CRYWM_COMMIT={}", git(&["rev-parse", "HEAD"]));
    println!("cargo:rustc-env=CRYWM_REPO={}", github_repo(&git(&["remote", "get-url", "origin"])));
    println!("cargo:rustc-env=CRYWM_SRC={}", root.display());
}
