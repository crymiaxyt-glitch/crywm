//! Interactive pieces for reedline: completion and syntax colors.

use crate::builtins::{path_commands, BUILTINS};
use nu_ansi_term::{Color, Style};
use reedline::{Completer, CompletionResult, Highlighter, Span, StyledText, Suggestion};
use std::{
    path::Path,
    sync::{Arc, Mutex},
    time::Instant,
};

/// What the shell knows, shared with the editor (updated before every prompt).
#[derive(Default)]
pub struct Known {
    pub aliases: Vec<String>,
    pub funcs: Vec<String>,
    pub vars: Vec<String>,
    pub path: String,
    pub home: String,
}

pub type Shared = Arc<Mutex<Known>>;

const KEYWORDS: &[&str] = &["if", "then", "elif", "else", "fi", "for", "in", "do", "done", "while", "until", "!", "{", "}"];

fn is_op(c: char) -> bool {
    matches!(c, '|' | '&' | ';' | '(' | ')' | '<' | '>')
}

/// Start of the word that ends at `pos` (backslash-escaped spaces stay in the word).
fn word_start(line: &str, pos: usize) -> usize {
    let b = line[..pos].as_bytes();
    let mut i = pos;
    while i > 0 {
        let c = b[i - 1] as char;
        if (c.is_whitespace() || is_op(c)) && !(i >= 2 && b[i - 2] == b'\\') {
            break;
        }
        i -= 1;
    }
    i
}

/// Is the word starting at `start` in command position?
fn command_position(line: &str, start: usize) -> bool {
    let before = line[..start].trim_end();
    if before.is_empty() || before.ends_with(is_op) {
        return true;
    }
    let prev = before.rsplit(|c: char| c.is_whitespace() || is_op(c)).next().unwrap_or("");
    matches!(prev, "sudo" | "doas" | "exec" | "command" | "time" | "nohup" | "then" | "do" | "else" | "!" | "env" | "watch" | "which" | "type" | "man")
}

fn first_word(line: &str, start: usize) -> &str {
    let seg = line[..start].rsplit(|c: char| is_op(c)).next().unwrap_or("");
    seg.split_whitespace().next().unwrap_or("")
}

fn escape(s: &str) -> String {
    let mut o = String::new();
    for c in s.chars() {
        if c.is_whitespace() || "'\"\\$`&|;()<>*?[]!#{}".contains(c) {
            o.push('\\');
        }
        o.push(c);
    }
    o
}

fn unescape(s: &str) -> String {
    let mut o = String::new();
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c == '\\' {
            if let Some(n) = it.next() {
                o.push(n);
            }
        } else {
            o.push(c);
        }
    }
    o
}

pub struct SobCompleter {
    pub known: Shared,
    exes: Vec<String>,
    exes_path: String,
    exes_at: Option<Instant>,
}

impl SobCompleter {
    pub fn new(known: Shared) -> Self {
        SobCompleter { known, exes: vec![], exes_path: String::new(), exes_at: None }
    }

    fn commands(&mut self, prefix: &str) -> Vec<(String, Option<String>)> {
        let k = self.known.lock().unwrap();
        let path = k.path.clone();
        if path != self.exes_path || self.exes_at.is_none_or(|t| t.elapsed().as_secs() > 30) {
            self.exes = path_commands(&path);
            self.exes_path = path;
            self.exes_at = Some(Instant::now());
        }
        let mut v: Vec<(String, Option<String>)> = vec![];
        for (b, _) in BUILTINS {
            v.push((b.to_string(), Some("builtin".into())));
        }
        for a in &k.aliases {
            v.push((a.clone(), Some("alias".into())));
        }
        for f in &k.funcs {
            v.push((f.clone(), Some("function".into())));
        }
        drop(k);
        for e in &self.exes {
            v.push((e.clone(), None));
        }
        let mut out: Vec<(String, Option<String>)> = v.into_iter().filter(|(n, _)| n.starts_with(prefix)).collect();
        out.sort_by(|a, b| a.0.len().cmp(&b.0.len()).then(a.0.cmp(&b.0)));
        out.dedup_by(|a, b| a.0 == b.0);
        out
    }

    /// Files (or only directories) matching the typed word.
    fn files(&self, word: &str, dirs_only: bool) -> Vec<(String, bool)> {
        let home = self.known.lock().unwrap().home.clone();
        let raw = unescape(word);
        let (dir_part, name_part) = match raw.rfind('/') {
            Some(i) => (&raw[..=i], &raw[i + 1..]),
            None => ("", raw.as_str()),
        };
        let lookup = if dir_part.is_empty() {
            ".".to_string()
        } else if let Some(rest) = dir_part.strip_prefix('~') {
            format!("{home}{rest}")
        } else {
            dir_part.to_string()
        };
        let (dir_part, lookup) = if std::path::Path::new(&lookup).is_dir() {
            (dir_part.to_string(), lookup)
        } else {
            match expand_short(&lookup) {
                // keep "~/" if the user typed it
                Some(full) => {
                    let shown = match dir_part.strip_prefix('~') {
                        Some(_) => full.strip_prefix(&home).map(|r| format!("~{r}")).unwrap_or(full.clone()),
                        None => full.clone(),
                    };
                    (format!("{}/", shown.trim_end_matches('/')), full)
                }
                None => return vec![],
            }
        };
        let dir_part = dir_part.as_str();
        let Ok(rd) = std::fs::read_dir(&lookup) else { return vec![] };
        let mut hits: Vec<(String, bool)> = vec![];
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') && !name_part.starts_with('.') {
                continue;
            }
            let is_dir = std::fs::metadata(e.path()).is_ok_and(|m| m.is_dir());
            if dirs_only && !is_dir {
                continue;
            }
            hits.push((name, is_dir));
        }
        let mut exact: Vec<(String, bool)> = hits.iter().filter(|(n, _)| n.starts_with(name_part)).cloned().collect();
        if exact.is_empty() {
            // nothing matches exactly: try ignoring case
            let lp = name_part.to_lowercase();
            exact = hits.into_iter().filter(|(n, _)| n.to_lowercase().starts_with(&lp)).collect();
        }
        exact.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        exact.into_iter().map(|(n, d)| (format!("{dir_part}{n}"), d)).collect()
    }
}

/// "/u/l/b/" → "/usr/local/bin" when every piece starts exactly one folder
/// (exact case first, then ignoring case).
pub fn expand_short(dir: &str) -> Option<String> {
    let abs = dir.starts_with('/');
    let mut cur = if abs { std::path::PathBuf::from("/") } else { std::path::PathBuf::from(".") };
    for piece in dir.split('/').filter(|p| !p.is_empty()) {
        let next = cur.join(piece);
        if piece == "." || piece == ".." || next.is_dir() {
            cur = next;
            continue;
        }
        let names: Vec<String> = std::fs::read_dir(&cur)
            .ok()?
            .flatten()
            .filter(|e| e.path().is_dir())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        let pick = |m: Vec<&String>| if m.len() == 1 { Some(m[0].clone()) } else { None };
        let exact = pick(names.iter().filter(|n| n.starts_with(piece)).collect());
        let lp = piece.to_lowercase();
        let found = exact.or_else(|| pick(names.iter().filter(|n| n.to_lowercase().starts_with(&lp)).collect()))?;
        cur = cur.join(found);
    }
    let s = cur.to_string_lossy().into_owned();
    Some(if abs { s } else { s.trim_start_matches("./").to_string() })
}

impl Completer for SobCompleter {
    fn complete(&mut self, line: &str, pos: usize) -> CompletionResult {
        let pos = pos.min(line.len());
        let start = word_start(line, pos);
        let word = &line[start..pos];
        let span = Span::new(start, pos);
        let mut out: Vec<Suggestion> = vec![];
        let sug = |value: String, desc: Option<String>, space: bool| Suggestion { value, description: desc, span, append_whitespace: space, ..Default::default() };

        if let Some(v) = word.strip_prefix('$') {
            let k = self.known.lock().unwrap();
            let mut vars: Vec<&String> = k.vars.iter().filter(|n| n.starts_with(v)).collect();
            vars.sort();
            out.extend(vars.into_iter().map(|n| sug(format!("${n}"), None, true)));
        } else if command_position(line, start) && word.is_empty() {
            // Tab on an empty line: folders here (typing one goes there), not
            // the thousands of commands on PATH
            for (p, is_dir) in self.files("", true) {
                if is_dir {
                    out.push(sug(format!("{}/", escape(&p)), None, false));
                }
            }
        } else if command_position(line, start) && !word.contains('/') && !word.starts_with('~') && !word.starts_with('.') {
            out.extend(self.commands(word).into_iter().map(|(n, d)| sug(n, d, true)));
        } else {
            let cmd = first_word(line, start);
            let dirs_only = matches!(cmd, "cd" | "z" | "pushd" | "rmdir");
            for (p, is_dir) in self.files(word, dirs_only) {
                let v = escape(&p);
                out.push(if is_dir { sug(format!("{v}/"), None, false) } else { sug(v, None, true) });
            }
        }
        CompletionResult::fresh(out)
    }
}

// ───────────────────────────── colors ─────────────────────────────

pub struct SobHighlighter {
    pub known: Shared,
}

impl SobHighlighter {
    fn is_command(&self, w: &str) -> bool {
        if BUILTINS.iter().any(|b| b.0 == w) {
            return true;
        }
        let k = self.known.lock().unwrap();
        if k.aliases.iter().any(|a| a == w) || k.funcs.iter().any(|f| f == w) {
            return true;
        }
        if w.contains('/') {
            return crate::exec::is_exe(Path::new(w)) || Path::new(w).is_dir();
        }
        k.path.split(':').filter(|d| !d.is_empty()).any(|d| crate::exec::is_exe(&Path::new(d).join(w)))
    }
}

impl Highlighter for SobHighlighter {
    fn highlight(&self, line: &str, _cursor: usize) -> StyledText {
        let mut st = StyledText::new();
        let plain = Style::new();
        let op = Style::new().fg(Color::Magenta);
        let string = Style::new().fg(Color::Yellow);
        let var = Style::new().fg(Color::Cyan);
        let comment = Style::new().fg(Color::DarkGray).italic();
        let good = Style::new().fg(Color::Green).bold();
        let bad = Style::new().fg(Color::Red).bold();
        let kw = Style::new().fg(Color::Purple).bold();
        let flag = Style::new().fg(Color::LightBlue);
        let path = Style::new().underline();

        let chars: Vec<(usize, char)> = line.char_indices().collect();
        let end_of = |k: usize| chars.get(k).map(|c| c.0).unwrap_or(line.len());
        let mut i = 0;
        let mut cmd_pos = true;
        while i < chars.len() {
            let (bi, c) = chars[i];
            if c.is_whitespace() {
                st.push((plain, c.to_string()));
                i += 1;
                continue;
            }
            if c == '#' {
                st.push((comment, line[bi..].to_string()));
                break;
            }
            if is_op(c) {
                let mut j = i + 1;
                while j < chars.len() && is_op(chars[j].1) && j - i < 3 {
                    j += 1;
                }
                st.push((op, line[bi..end_of(j)].to_string()));
                cmd_pos = !matches!(c, '<' | '>');
                i = j;
                continue;
            }
            // a word: pieces of quoted strings / variables / plain text
            let mut pieces: Vec<(u8, String)> = vec![]; // 0 plain, 1 string, 2 var
            let mut raw = String::new();
            while i < chars.len() {
                let (_, c) = chars[i];
                if c.is_whitespace() || is_op(c) {
                    break;
                }
                match c {
                    '\'' | '"' => {
                        let q = c;
                        let mut s = String::from(c);
                        i += 1;
                        while i < chars.len() && chars[i].1 != q {
                            if chars[i].1 == '\\' && q == '"' && i + 1 < chars.len() {
                                s.push('\\');
                                i += 1;
                            }
                            s.push(chars[i].1);
                            i += 1;
                        }
                        if i < chars.len() {
                            s.push(q);
                            i += 1;
                        }
                        raw.push_str(&s[1..s.len().saturating_sub(1).max(1)]);
                        pieces.push((1, s));
                    }
                    '$' => {
                        let mut s = String::from('$');
                        i += 1;
                        if i < chars.len() && (chars[i].1 == '{' || chars[i].1 == '(') {
                            let close = if chars[i].1 == '{' { '}' } else { ')' };
                            while i < chars.len() && chars[i].1 != close {
                                s.push(chars[i].1);
                                i += 1;
                            }
                            if i < chars.len() {
                                s.push(close);
                                i += 1;
                            }
                        } else {
                            while i < chars.len() && (chars[i].1.is_alphanumeric() || "_?#!@*$".contains(chars[i].1)) {
                                s.push(chars[i].1);
                                i += 1;
                                if s.len() == 2 && !s[1..].chars().all(|c| c.is_alphanumeric() || c == '_') {
                                    break;
                                }
                            }
                        }
                        pieces.push((2, s));
                    }
                    '\\' => {
                        let mut s = String::from('\\');
                        i += 1;
                        if i < chars.len() {
                            s.push(chars[i].1);
                            raw.push(chars[i].1);
                            i += 1;
                        }
                        pieces.push((0, s));
                    }
                    _ => {
                        raw.push(c);
                        match pieces.last_mut() {
                            Some((0, s)) => s.push(c),
                            _ => pieces.push((0, c.to_string())),
                        }
                        i += 1;
                    }
                }
            }
            let is_assign = cmd_pos && raw.split_once('=').is_some_and(|(n, _)| crate::parse::is_name(n));
            let base = if is_assign {
                var
            } else if cmd_pos {
                if KEYWORDS.contains(&raw.as_str()) {
                    kw
                } else if pieces.len() == 1 && self.is_command(&raw) {
                    good
                } else if pieces.iter().any(|p| p.0 != 0) {
                    plain
                } else {
                    bad
                }
            } else if raw.starts_with('-') {
                flag
            } else if raw.len() > 1 && (raw.contains('/') || raw.starts_with('~')) && {
                let home = self.known.lock().unwrap().home.clone();
                let p = if let Some(r) = raw.strip_prefix('~') { format!("{home}{r}") } else { raw.clone() };
                Path::new(&p).exists()
            } {
                path
            } else {
                plain
            };
            for (k, s) in pieces {
                st.push((
                    match k {
                        1 => string,
                        2 => var,
                        _ => base,
                    },
                    s,
                ));
            }
            // keywords and assignments keep command position
            cmd_pos = is_assign || (cmd_pos && KEYWORDS.contains(&raw.as_str())) || (cmd_pos && matches!(raw.as_str(), "sudo" | "doas" | "exec" | "time" | "nohup" | "env" | "command"));
        }
        st
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn comp() -> SobCompleter {
        let k = Arc::new(Mutex::new(Known { path: "/usr/bin:/bin".into(), home: "/tmp".into(), aliases: vec!["ll".into()], vars: vec!["HOME".into(), "PATH".into()], ..Default::default() }));
        SobCompleter::new(k)
    }
    fn values(r: CompletionResult) -> Vec<String> {
        r.into_shared().unwrap().iter().map(|s| s.value.clone()).collect()
    }

    #[test]
    fn commands_and_files() {
        let mut c = comp();
        let v = values(c.complete("ech", 3));
        assert!(v.contains(&"echo".to_string()), "{v:?}");
        let v = values(c.complete("ls | ll", 7));
        assert!(v.contains(&"ll".to_string()));
        let v = values(c.complete("echo $HO", 8));
        assert_eq!(v, vec!["$HOME"]);
        let v = values(c.complete("cat /et", 7));
        assert_eq!(v, vec!["/etc/"]);
        assert_eq!(super::expand_short("/u/sh/"), None.or(super::expand_short("/usr/share/")));
        assert_eq!(super::expand_short("/us/loca/bi").as_deref(), Some("/usr/local/bin"));
        assert!(values(c.complete("", 0)).iter().all(|v| v.ends_with('/')), "empty Tab lists folders, not commands");
        let v = values(c.complete("cd /us", 6));
        assert_eq!(v, vec!["/usr/"]);
        assert!(command_position("sudo ", 5));
        assert!(!command_position("ls ", 3));
        assert_eq!(escape("a b"), "a\\ b");
        assert_eq!(word_start("ls my\\ fi", 9), 3);
    }

    #[test]
    fn colors() {
        let h = SobHighlighter { known: comp().known.clone() };
        let t = h.highlight("echo 'hi' $HOME | nosuchcmd -x # c", 0);
        let joined: String = t.buffer.iter().map(|(_, s)| s.as_str()).collect();
        assert_eq!(joined, "echo 'hi' $HOME | nosuchcmd -x # c");
    }
}
