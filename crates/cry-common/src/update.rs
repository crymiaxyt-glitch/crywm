//! crywm releases on GitHub: "is there a newer one, and how many am I behind?"
//! Every release carries a ready-built tarball, so updating is a download.
use serde::Deserialize;
use std::process::Command;

#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct Asset {
    pub name: String,
    pub browser_download_url: String,
    #[serde(default)]
    pub size: u64,
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct Release {
    pub tag_name: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub body: Option<String>,
    #[serde(default)]
    pub draft: bool,
    #[serde(default)]
    pub prerelease: bool,
    #[serde(default)]
    pub assets: Vec<Asset>,
}

impl Release {
    pub fn version(&self) -> Option<(u32, u32, u32)> {
        parse_version(&self.tag_name)
    }
    pub fn asset(&self, name: &str) -> Option<&Asset> {
        self.assets.iter().find(|a| a.name == name)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Status {
    /// nothing newer (or no releases yet)
    UpToDate,
    /// newest release first, and how many releases newer than us there are
    Behind { latest: Release, count: u32 },
}

/// "v0.3.1" / "0.3" / "crywm-0.3.1" → (0, 3, 1)
pub fn parse_version(s: &str) -> Option<(u32, u32, u32)> {
    let start = s.find(|c: char| c.is_ascii_digit())?;
    let core = s[start..].split(['-', '+', ' ']).next()?;
    let mut it = core.split('.').map(|p| p.parse::<u32>());
    let major = it.next()?.ok()?;
    let minor = it.next().unwrap_or(Ok(0)).ok()?;
    let patch = it.next().unwrap_or(Ok(0)).ok()?;
    Some((major, minor, patch))
}

/// Which of `releases` are newer than `current` (drafts and pre-releases skipped).
pub fn compare(current: &str, releases: &[Release]) -> Status {
    let Some(cur) = parse_version(current) else { return Status::UpToDate };
    let mut newer: Vec<&Release> = releases.iter().filter(|r| !r.draft && !r.prerelease && r.version().is_some_and(|v| v > cur)).collect();
    newer.sort_by_key(|r| std::cmp::Reverse(r.version()));
    match newer.first() {
        Some(latest) => Status::Behind { latest: (*latest).clone(), count: newer.len() as u32 },
        None => Status::UpToDate,
    }
}

fn safe_repo(repo: &str) -> bool {
    !repo.is_empty() && repo.contains('/') && !repo.contains("..") && repo.chars().all(|c| c.is_ascii_alphanumeric() || "-_./".contains(c))
}

/// The repo's releases, newest first (GitHub API via curl).
pub fn releases(repo: &str) -> Result<Vec<Release>, String> {
    if !safe_repo(repo) {
        return Err("this build doesn't know which github repo it came from".into());
    }
    // CRYWM_RELEASES_URL: a test server or a mirror with the same JSON
    let url = std::env::var("CRYWM_RELEASES_URL").unwrap_or_else(|_| format!("https://api.github.com/repos/{repo}/releases?per_page=30"));
    let out = Command::new("curl")
        .args(["-sSL", "--max-time", "20", "-H", "Accept: application/vnd.github+json", "-w", "\n%{http_code}", &url])
        .output()
        .map_err(|e| format!("curl: {e}"))?;
    let text = String::from_utf8_lossy(&out.stdout);
    let (body, code) = text.rsplit_once('\n').unwrap_or((&text, ""));
    match code {
        "200" => serde_json::from_str(body).map_err(|e| format!("github sent something odd: {e}")),
        "404" => Err(format!("github has no repo {repo} (or it's private)")),
        "403" | "429" => Err("github rate limit, try again in a bit".into()),
        "" => Err(String::from_utf8_lossy(&out.stderr).trim().to_string()),
        c => Err(format!("github answered {c}")),
    }
}

pub fn check(repo: &str, current: &str) -> Result<Status, String> {
    Ok(compare(current, &releases(repo)?))
}

/// "1 release" / "3 releases"
pub fn count(n: u32) -> String {
    format!("{n} release{}", if n == 1 { "" } else { "s" })
}

/// What the release tarball for this machine is called.
pub fn tarball_name(tag: &str) -> String {
    let v = tag.trim_start_matches('v');
    format!("crywm-{v}-{}-linux.tar.gz", std::env::consts::ARCH)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rel(tag: &str) -> Release {
        Release { tag_name: tag.into(), name: None, body: None, draft: false, prerelease: false, assets: vec![] }
    }

    #[test]
    fn versions() {
        assert_eq!(parse_version("v0.3.1"), Some((0, 3, 1)));
        assert_eq!(parse_version("0.3"), Some((0, 3, 0)));
        assert_eq!(parse_version("crywm-1.2.3-beta"), Some((1, 2, 3)));
        assert_eq!(parse_version("latest"), None);
    }

    #[test]
    fn behind_counts_only_newer_real_releases() {
        let mut pre = rel("v0.9.0");
        pre.prerelease = true;
        let rs = vec![rel("v0.2.0"), rel("v0.3.0"), rel("v0.4.1"), pre, rel("v0.1.0")];
        match compare("0.2.0", &rs) {
            Status::Behind { latest, count } => {
                assert_eq!(latest.tag_name, "v0.4.1");
                assert_eq!(count, 2);
            }
            s => panic!("{s:?}"),
        }
        assert_eq!(compare("0.4.1", &rs), Status::UpToDate);
        assert_eq!(compare("0.2.0", &[]), Status::UpToDate);
        assert_eq!(count(1), "1 release");
    }

    #[test]
    fn parses_github_json() {
        let j = r#"[{"tag_name":"v0.3.0","name":"crywm 0.3.0","body":"new stuff","draft":false,"prerelease":false,
                    "assets":[{"name":"crywm-0.3.0-x86_64-linux.tar.gz","browser_download_url":"https://x/y","size":5}]}]"#;
        let r: Vec<Release> = serde_json::from_str(j).unwrap();
        assert_eq!(r[0].asset("crywm-0.3.0-x86_64-linux.tar.gz").unwrap().size, 5);
        assert!(tarball_name("v0.3.0").starts_with("crywm-0.3.0-"));
    }
}
