//! Git in puddle: what changed in the folder you're looking at, the branch and
//! how far it is from its remote, plus the everyday actions (stage, discard,
//! commit, pull, push, clone). Everything runs `git` itself.
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    process::Command,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Mark {
    /// changed, not staged
    Modified,
    /// staged (added or changed)
    Staged,
    /// new file git doesn't track
    Untracked,
    Deleted,
    Conflict,
    Ignored,
}

impl Mark {
    pub fn letter(self) -> &'static str {
        match self {
            Mark::Modified => "M",
            Mark::Staged => "A",
            Mark::Untracked => "?",
            Mark::Deleted => "D",
            Mark::Conflict => "!",
            Mark::Ignored => "",
        }
    }
    pub fn rgb(self) -> [u8; 3] {
        match self {
            Mark::Modified => [255, 183, 77],
            Mark::Staged => [120, 220, 120],
            Mark::Untracked => [120, 170, 255],
            Mark::Deleted => [255, 110, 110],
            Mark::Conflict => [255, 80, 80],
            Mark::Ignored => [110, 110, 120],
        }
    }
    pub fn words(self) -> &'static str {
        match self {
            Mark::Modified => "changed",
            Mark::Staged => "staged",
            Mark::Untracked => "new, not tracked",
            Mark::Deleted => "deleted",
            Mark::Conflict => "merge conflict",
            Mark::Ignored => "ignored by git",
        }
    }
    /// which mark wins when a folder holds several
    fn weight(self) -> u8 {
        match self {
            Mark::Conflict => 6,
            Mark::Modified => 5,
            Mark::Deleted => 4,
            Mark::Staged => 3,
            Mark::Untracked => 2,
            Mark::Ignored => 1,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Info {
    pub root: PathBuf,
    pub branch: String,
    pub upstream: Option<String>,
    pub ahead: u32,
    pub behind: u32,
    /// changed files in the whole repo (not counting ignored)
    pub changed: usize,
    pub staged: usize,
    /// marks for the names in the folder being shown (files and folders)
    pub marks: HashMap<String, Mark>,
}

fn git(dir: &Path, args: &[&str]) -> Option<std::process::Output> {
    Command::new("git").arg("-C").arg(dir).args(args).env("GIT_TERMINAL_PROMPT", "0").env("GIT_OPTIONAL_LOCKS", "0").output().ok()
}

/// "## main...origin/main [ahead 1, behind 2]"
pub fn parse_branch(line: &str) -> (String, Option<String>, u32, u32) {
    let l = line.trim_start_matches("## ");
    let (names, counts) = match l.find(" [") {
        Some(i) => (&l[..i], &l[i + 2..l.len().saturating_sub(1)]),
        None => (l, ""),
    };
    let (branch, up) = match names.split_once("...") {
        Some((b, u)) => (b.to_string(), Some(u.to_string())),
        None => (names.trim_start_matches("No commits yet on ").to_string(), None),
    };
    let mut ahead = 0;
    let mut behind = 0;
    for part in counts.split(", ") {
        if let Some(n) = part.strip_prefix("ahead ") {
            ahead = n.parse().unwrap_or(0);
        } else if let Some(n) = part.strip_prefix("behind ") {
            behind = n.parse().unwrap_or(0);
        }
    }
    (branch, up, ahead, behind)
}

fn mark_of(xy: &str) -> Mark {
    let b = xy.as_bytes();
    let (x, y) = (b.first().copied().unwrap_or(b' '), b.get(1).copied().unwrap_or(b' '));
    match (x, y) {
        (b'?', b'?') => Mark::Untracked,
        (b'!', b'!') => Mark::Ignored,
        (b'U', _) | (_, b'U') | (b'A', b'A') | (b'D', b'D') => Mark::Conflict,
        (_, b'M') | (_, b'T') => Mark::Modified,
        (_, b'D') => Mark::Deleted,
        (b'D', b' ') => Mark::Deleted,
        _ => Mark::Staged,
    }
}

/// Parse `git status --porcelain=v1 -z -b --ignored` for the folder `rel`
/// (relative to the repo root, "" = the root): marks per name in that folder.
pub fn parse_status(out: &str, rel: &str) -> Info {
    let mut info = Info::default();
    let mut items = out.split('\0').filter(|s| !s.is_empty()).peekable();
    let prefix = if rel.is_empty() { String::new() } else { format!("{}/", rel.trim_end_matches('/')) };
    while let Some(item) = items.next() {
        if item.starts_with("## ") {
            let (b, u, a, be) = parse_branch(item);
            info.branch = b;
            info.upstream = u;
            info.ahead = a;
            info.behind = be;
            continue;
        }
        if item.len() < 4 {
            continue;
        }
        let (xy, path) = item.split_at(2);
        let path = &path[1..];
        // renames carry the old name as the next item
        if xy.starts_with('R') || xy.starts_with('C') {
            items.next();
        }
        let m = mark_of(xy);
        if m != Mark::Ignored {
            info.changed += 1;
            if m != Mark::Conflict && !matches!(xy.as_bytes()[0], b' ' | b'?' | b'!') {
                info.staged += 1;
            }
        }
        let Some(inside) = path.strip_prefix(prefix.as_str()) else { continue };
        let name = inside.trim_end_matches('/').split('/').next().unwrap_or("");
        if name.is_empty() {
            continue;
        }
        // a folder takes its loudest child's mark; ignored only if it's ignored itself
        let direct = !inside.trim_end_matches('/').contains('/');
        if m == Mark::Ignored && !direct {
            continue;
        }
        let e = info.marks.entry(name.to_string()).or_insert(m);
        if m.weight() > e.weight() {
            *e = m;
        }
    }
    info
}

/// Git info for the folder `dir`, if it's inside a repo.
pub fn status(dir: &Path) -> Option<Info> {
    let top = git(dir, &["rev-parse", "--show-toplevel"])?;
    if !top.status.success() {
        return None;
    }
    let root = PathBuf::from(String::from_utf8_lossy(&top.stdout).trim());
    let rel = dir.canonicalize().ok()?.strip_prefix(root.canonicalize().ok()?).ok()?.to_string_lossy().into_owned();
    let o = git(&root, &["status", "--porcelain=v1", "-z", "-b", "--ignored=matching", "-unormal"])?;
    if !o.status.success() {
        return None;
    }
    let mut info = parse_status(&String::from_utf8_lossy(&o.stdout), &rel);
    info.root = root;
    Some(info)
}

/// Run a git command for an action; Ok(short message) or Err(what git said).
pub fn run(dir: &Path, args: &[&str]) -> Result<String, String> {
    let o = git(dir, args).ok_or("git isn't installed")?;
    let text = |b: &[u8]| String::from_utf8_lossy(b).trim().to_string();
    if o.status.success() {
        let s = text(&o.stdout);
        let e = text(&o.stderr);
        Ok(if s.is_empty() { e } else { s })
    } else {
        let e = text(&o.stderr);
        Err(if e.is_empty() { text(&o.stdout) } else { e }.lines().filter(|l| !l.starts_with("hint:")).take(3).collect::<Vec<_>>().join(" · "))
    }
}

pub fn stage(root: &Path, files: &[PathBuf]) -> Result<String, String> {
    let mut args: Vec<String> = vec!["add".into(), "--".into()];
    args.extend(files.iter().map(|f| f.to_string_lossy().into_owned()));
    run(root, &args.iter().map(String::as_str).collect::<Vec<_>>())
}

pub fn unstage(root: &Path, files: &[PathBuf]) -> Result<String, String> {
    let mut args: Vec<String> = vec!["restore".into(), "--staged".into(), "--".into()];
    args.extend(files.iter().map(|f| f.to_string_lossy().into_owned()));
    run(root, &args.iter().map(String::as_str).collect::<Vec<_>>())
}

/// Throw away changes to tracked files (back to the last commit).
pub fn discard(root: &Path, files: &[PathBuf]) -> Result<String, String> {
    let mut args: Vec<String> = vec!["restore".into(), "--staged".into(), "--worktree".into(), "--".into()];
    args.extend(files.iter().map(|f| f.to_string_lossy().into_owned()));
    run(root, &args.iter().map(String::as_str).collect::<Vec<_>>())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn branch_line() {
        assert_eq!(parse_branch("## main...origin/main [ahead 1, behind 2]"), ("main".into(), Some("origin/main".into()), 1, 2));
        assert_eq!(parse_branch("## main"), ("main".into(), None, 0, 0));
        assert_eq!(parse_branch("## No commits yet on main"), ("main".into(), None, 0, 0));
        assert_eq!(parse_branch("## dev...origin/dev [behind 3]").3, 3);
    }

    #[test]
    fn marks_in_a_folder() {
        let out = "## main...origin/main [ahead 2]\0 M src/a.rs\0M  src/b.rs\0?? src/new/\0?? notes.txt\0!! target/\0!! src/x.o\0R  src/c.rs\0src/old.rs\0UU src/sub/m.rs\0";
        let root = parse_status(out, "");
        assert_eq!(root.branch, "main");
        assert_eq!(root.ahead, 2);
        assert_eq!(root.marks["src"], Mark::Conflict, "loudest child wins");
        assert_eq!(root.marks["notes.txt"], Mark::Untracked);
        assert_eq!(root.marks["target"], Mark::Ignored);
        assert_eq!(root.changed, 6);
        assert_eq!(root.staged, 2);
        let src = parse_status(out, "src");
        assert_eq!(src.marks["a.rs"], Mark::Modified);
        assert_eq!(src.marks["b.rs"], Mark::Staged);
        assert_eq!(src.marks["new"], Mark::Untracked);
        assert_eq!(src.marks["c.rs"], Mark::Staged);
        assert_eq!(src.marks["x.o"], Mark::Ignored);
        assert_eq!(src.marks["sub"], Mark::Conflict);
        assert!(!src.marks.contains_key("old.rs"));
    }

    #[test]
    fn real_repo() {
        let d = std::env::temp_dir().join(format!("puddle-git-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("sub")).unwrap();
        let g = |a: &[&str]| run(&d, a).unwrap();
        g(&["init", "-q", "-b", "main"]);
        std::fs::write(d.join("sub/a.txt"), "one\n").unwrap();
        g(&["add", "."]);
        g(&["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-qm", "x"]);
        std::fs::write(d.join("sub/a.txt"), "two\n").unwrap();
        let s = status(&d.join("sub")).unwrap();
        assert_eq!(s.branch, "main");
        assert_eq!(s.marks["a.txt"], Mark::Modified);
        assert_eq!(status(&d).unwrap().marks["sub"], Mark::Modified);
        stage(&d, &[PathBuf::from("sub/a.txt")]).unwrap();
        assert_eq!(status(&d.join("sub")).unwrap().marks["a.txt"], Mark::Staged);
        unstage(&d, &[PathBuf::from("sub/a.txt")]).unwrap();
        discard(&d, &[PathBuf::from("sub/a.txt")]).unwrap();
        assert_eq!(std::fs::read_to_string(d.join("sub/a.txt")).unwrap(), "one\n");
        assert!(status(&d).unwrap().marks.is_empty());
        assert!(status(&std::env::temp_dir()).is_none() || std::env::temp_dir().join(".git").exists());
        let _ = std::fs::remove_dir_all(&d);
    }
}
