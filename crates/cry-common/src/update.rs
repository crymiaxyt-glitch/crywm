//! "How many commits behind GitHub is this build?" (GitHub's compare API via curl)
use std::process::Command;

#[derive(Debug, Clone, PartialEq)]
pub enum Status {
    UpToDate,
    Behind(u32),
    /// the build has commits GitHub doesn't know (local changes)
    Local,
}

/// Commits on `repo`'s `branch` that `commit` doesn't have.
pub fn check(repo: &str, branch: &str, commit: &str) -> Result<Status, String> {
    if repo.is_empty() || commit.is_empty() {
        return Err("this build doesn't know where it came from (not built from a git clone)".into());
    }
    let ok = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || "-_./".contains(c)) && !s.contains("..");
    if !ok(repo) || !ok(branch) || !commit.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err("bad repo, branch or commit".into());
    }
    let url = format!("https://api.github.com/repos/{repo}/compare/{commit}...{branch}");
    let out = Command::new("curl")
        .args(["-sSL", "--max-time", "20", "-H", "Accept: application/vnd.github+json", "-w", "\n%{http_code}", &url])
        .output()
        .map_err(|e| format!("curl: {e}"))?;
    let text = String::from_utf8_lossy(&out.stdout);
    let (body, code) = text.rsplit_once('\n').unwrap_or((&text, ""));
    match code {
        "200" => parse(body).ok_or_else(|| "GitHub sent something unexpected".into()),
        // our commit isn't on GitHub: built from local changes
        "404" => Ok(Status::Local),
        "403" | "429" => Err("GitHub rate limit, try again later".into()),
        "" => Err(String::from_utf8_lossy(&out.stderr).trim().to_string()),
        c => Err(format!("GitHub answered {c}")),
    }
}

pub fn parse(json: &str) -> Option<Status> {
    let v: serde_json::Value = serde_json::from_str(json).ok()?;
    let ahead = v.get("ahead_by")?.as_u64()? as u32;
    let behind = v.get("behind_by")?.as_u64()?;
    Some(match (ahead, behind) {
        (0, 0) => Status::UpToDate,
        (0, _) => Status::Local,
        (n, _) => Status::Behind(n),
    })
}

/// "1 update" / "5 updates"
pub fn count(n: u32) -> String {
    format!("{n} update{}", if n == 1 { "" } else { "s" })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_compare() {
        assert_eq!(parse(r#"{"status":"identical","ahead_by":0,"behind_by":0}"#), Some(Status::UpToDate));
        assert_eq!(parse(r#"{"status":"ahead","ahead_by":3,"behind_by":0}"#), Some(Status::Behind(3)));
        assert_eq!(parse(r#"{"status":"behind","ahead_by":0,"behind_by":2}"#), Some(Status::Local));
        assert_eq!(parse(r#"{"status":"diverged","ahead_by":4,"behind_by":1}"#), Some(Status::Behind(4)));
        assert_eq!(parse("nope"), None);
        assert_eq!(count(1), "1 update");
        assert_eq!(count(7), "7 updates");
    }

    #[test]
    fn refuses_odd_input() {
        assert!(check("a/b", "main", "zzz").is_err());
        assert!(check("a/../b", "main", "abc").is_err());
        assert!(check("", "main", "abc").is_err());
    }
}
