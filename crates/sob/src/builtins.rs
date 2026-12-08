//! Builtin commands.

use crate::{
    exec::{flush, out, quote, Flow, Shell, SIGNALS},
    parse::{is_name, Cmd, Simple, Word},
};
use std::path::{Component, Path, PathBuf};

pub const BUILTINS: &[(&str, &str)] = &[
    ("cd", "cd [dir|-|-N]       change directory (- back, -2 two back; see `d`)"),
    ("d", "d                   folders you've been in, newest first (cd -N goes there)"),
    ("path", "path [add|rm|fix]   show PATH; `path add DIR` / `path rm DIR|N` (saved)"),
    ("z", "z words...          jump to the best matching visited directory (z -l lists)"),
    ("pwd", "pwd                 print the current directory"),
    ("echo", "echo [-n] [-e] args print arguments"),
    ("exit", "exit [n]            leave the shell"),
    ("export", "export [-n] NAME[=v] mark variables for child processes"),
    ("unset", "unset [-f] names    remove variables (or functions)"),
    ("local", "local NAME[=v]      variable that ends with the function"),
    ("alias", "alias [name[=v]]    define or list aliases"),
    ("unalias", "unalias [-a] names  remove aliases"),
    ("source", "source file [args]  run a file in this shell"),
    (".", ". file [args]       same as source"),
    ("eval", "eval args           run the arguments as a command"),
    ("exec", "exec [cmd]          replace the shell (or apply redirections)"),
    ("jobs", "jobs [-p]           list background and stopped jobs"),
    ("fg", "fg [%n]             bring a job to the foreground"),
    ("bg", "bg [%n]             continue a stopped job in the background"),
    ("wait", "wait [%n|pid]       wait for background jobs"),
    ("kill", "kill [-SIG] %n|pid  send a signal (kill -l lists them)"),
    ("type", "type names          say what a name runs"),
    ("command", "command [-v] cmd    run cmd skipping functions"),
    ("history", "history [n]         show history"),
    ("set", "set [-eux] [-- args] shell options / positional arguments"),
    ("shift", "shift [n]           drop positional arguments"),
    ("read", "read [-r] [-p p] vars read a line into variables"),
    ("test", "test expr           check files, strings and numbers"),
    ("[", "[ expr ]            same as test"),
    ("true", "true                succeed"),
    ("false", "false               fail"),
    (":", ":                   do nothing"),
    ("return", "return [n]          leave a function"),
    ("break", "break [n]           leave a loop"),
    ("continue", "continue [n]        next loop iteration"),
    ("trap", "trap cmd EXIT       run cmd when the shell exits"),
    ("umask", "umask [mode]        file creation mask"),
    ("help", "help                this list"),
];

pub fn is_builtin(n: &str) -> bool {
    BUILTINS.iter().any(|(b, _)| *b == n)
}

fn levenshtein(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut prev = row[0];
        row[0] = i + 1;
        for j in 0..b.len() {
            let cur = row[j + 1];
            row[j + 1] = (prev + (ca != b[j]) as usize).min(row[j] + 1).min(cur + 1);
            prev = cur;
        }
    }
    row[b.len()]
}

/// Every command name: builtins, aliases, functions, PATH.
pub fn all_commands(sh: &Shell) -> Vec<String> {
    let mut v: Vec<String> = BUILTINS.iter().map(|b| b.0.to_string()).collect();
    v.extend(sh.aliases.keys().cloned());
    v.extend(sh.funcs.keys().cloned());
    v.extend(path_commands(sh.vars.get("PATH").map(String::as_str).unwrap_or("")));
    v
}

pub fn path_commands(path: &str) -> Vec<String> {
    let mut v = vec![];
    for d in path.split(':').filter(|d| !d.is_empty()) {
        if let Ok(rd) = std::fs::read_dir(d) {
            for e in rd.flatten() {
                if crate::exec::is_exe(&e.path()) {
                    v.push(e.file_name().to_string_lossy().into_owned());
                }
            }
        }
    }
    v.sort();
    v.dedup();
    v
}

pub fn did_you_mean(sh: &Shell, name: &str) -> Option<String> {
    let max = if name.chars().count() <= 3 { 1 } else { 2 };
    all_commands(sh)
        .into_iter()
        .map(|c| (levenshtein(name, &c), c))
        .filter(|(d, _)| *d <= max)
        .min_by(|a, b| a.0.cmp(&b.0).then(a.1.len().cmp(&b.1.len())))
        .map(|(_, c)| c)
}

/// Lexical cleanup of `.` and `..` (keeps symlinked paths as typed).
fn normalize(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            c => out.push(c),
        }
    }
    if out.as_os_str().is_empty() {
        out.push("/");
    }
    out
}

fn job_arg(sh: &Shell, a: Option<&String>) -> Option<usize> {
    match a {
        None => sh.jobs.len().checked_sub(1),
        Some(s) => {
            let n: usize = s.trim_start_matches('%').parse().ok()?;
            sh.jobs.iter().position(|j| j.id == n)
        }
    }
}

fn test(a: &[&str]) -> Result<bool, String> {
    if let Some(i) = a.iter().position(|x| *x == "-o") {
        return Ok(test(&a[..i])? || test(&a[i + 1..])?);
    }
    if let Some(i) = a.iter().position(|x| *x == "-a") {
        if i > 0 && a.len() != 2 {
            return Ok(test(&a[..i])? && test(&a[i + 1..])?);
        }
    }
    if a.first() == Some(&"!") {
        return Ok(!test(&a[1..])?);
    }
    if a.len() >= 3 && a[0] == "(" && a[a.len() - 1] == ")" {
        return test(&a[1..a.len() - 1]);
    }
    let meta = |p: &str| std::fs::metadata(p);
    let access = |p: &str, m: i32| std::ffi::CString::new(p).is_ok_and(|c| unsafe { libc::access(c.as_ptr(), m) } == 0);
    let num = |s: &str| s.trim().parse::<i64>().map_err(|_| format!("{s}: integer expected"));
    match a {
        [] => Ok(false),
        [s] => Ok(!s.is_empty()),
        [op, x] => {
            use std::os::unix::fs::FileTypeExt;
            Ok(match *op {
                "-n" => !x.is_empty(),
                "-z" => x.is_empty(),
                "-e" | "-a" => meta(x).is_ok(),
                "-f" => meta(x).is_ok_and(|m| m.is_file()),
                "-d" => meta(x).is_ok_and(|m| m.is_dir()),
                "-s" => meta(x).is_ok_and(|m| m.len() > 0),
                "-L" | "-h" => std::fs::symlink_metadata(x).is_ok_and(|m| m.file_type().is_symlink()),
                "-p" => meta(x).is_ok_and(|m| m.file_type().is_fifo()),
                "-S" => meta(x).is_ok_and(|m| m.file_type().is_socket()),
                "-b" => meta(x).is_ok_and(|m| m.file_type().is_block_device()),
                "-c" => meta(x).is_ok_and(|m| m.file_type().is_char_device()),
                "-r" => access(x, libc::R_OK),
                "-w" => access(x, libc::W_OK),
                "-x" => access(x, libc::X_OK),
                "-t" => unsafe { libc::isatty(num(x)? as i32) == 1 },
                _ => return Err(format!("{op}: unknown test")),
            })
        }
        [x, op, y] => {
            let mt = |p: &str| meta(p).and_then(|m| m.modified()).ok();
            Ok(match *op {
                "=" | "==" => x == y,
                "!=" => x != y,
                "<" => x < y,
                ">" => x > y,
                "-eq" => num(x)? == num(y)?,
                "-ne" => num(x)? != num(y)?,
                "-lt" => num(x)? < num(y)?,
                "-le" => num(x)? <= num(y)?,
                "-gt" => num(x)? > num(y)?,
                "-ge" => num(x)? >= num(y)?,
                "-nt" => mt(x) > mt(y),
                "-ot" => mt(x) < mt(y),
                "-ef" => {
                    use std::os::unix::fs::MetadataExt;
                    matches!((meta(x), meta(y)), (Ok(a), Ok(b)) if a.dev() == b.dev() && a.ino() == b.ino())
                }
                _ => return Err(format!("{op}: unknown operator")),
            })
        }
        _ => Err("too many arguments".into()),
    }
}

fn echo_escapes(s: &str) -> (String, bool) {
    let mut o = String::new();
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        if c != '\\' {
            o.push(c);
            continue;
        }
        match it.next() {
            Some('n') => o.push('\n'),
            Some('t') => o.push('\t'),
            Some('r') => o.push('\r'),
            Some('a') => o.push('\x07'),
            Some('b') => o.push('\x08'),
            Some('e') | Some('E') => o.push('\x1b'),
            Some('\\') => o.push('\\'),
            Some('c') => return (o, true),
            Some('0') => {
                let mut n = 0u32;
                for _ in 0..3 {
                    match it.peek().and_then(|c| c.to_digit(8)) {
                        Some(d) => {
                            n = n * 8 + d;
                            it.next();
                        }
                        None => break,
                    }
                }
                o.push(char::from_u32(n).unwrap_or('?'));
            }
            Some('x') => {
                let mut n = 0u32;
                for _ in 0..2 {
                    match it.peek().and_then(|c| c.to_digit(16)) {
                        Some(d) => {
                            n = n * 16 + d;
                            it.next();
                        }
                        None => break,
                    }
                }
                o.push(char::from_u32(n).unwrap_or('?'));
            }
            Some(c) => {
                o.push('\\');
                o.push(c);
            }
            None => o.push('\\'),
        }
    }
    (o, false)
}

pub fn history_file() -> PathBuf {
    let base = std::env::var("XDG_DATA_HOME").map(PathBuf::from).unwrap_or_else(|_| PathBuf::from(crate::expand::home()).join(".local/share"));
    base.join("sob/history")
}

impl Shell {
    pub fn builtin(&mut self, argv: &[String]) -> i32 {
        let args = &argv[1..];
        let a: Vec<&str> = args.iter().map(String::as_str).collect();
        match argv[0].as_str() {
            "true" | ":" => 0,
            "false" => 1,
            "pwd" => {
                out(&format!("{}\n", self.var("PWD").unwrap_or_else(|| std::env::current_dir().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default())));
                0
            }
            "cd" => {
                let target = match a.first() {
                    None => crate::expand::home(),
                    Some(n) if n.len() > 1 && n.starts_with('-') && n[1..].chars().all(|c| c.is_ascii_digit()) => {
                        let k: usize = n[1..].parse().unwrap_or(0);
                        match k.checked_sub(1).and_then(|i| self.dirhist.get(i)).cloned() {
                            Some(d) => {
                                out(&format!("{d}\n"));
                                d
                            }
                            None => {
                                eprintln!("sob: cd: only {} folders back (see `d`)", self.dirhist.len());
                                return 1;
                            }
                        }
                    }
                    Some(&"-") => match self.var("OLDPWD") {
                        Some(o) => {
                            out(&format!("{o}\n"));
                            o
                        }
                        None => {
                            eprintln!("sob: cd: no previous directory");
                            return 1;
                        }
                    },
                    Some(t) => t.to_string(),
                };
                self.cd(&target)
            }
            "d" => {
                let home = crate::expand::home();
                for (i, d) in self.dirhist.iter().enumerate().take(20) {
                    let short = match d.strip_prefix(&home) {
                        Some(r) if home != "/" => format!("~{r}"),
                        _ => d.clone(),
                    };
                    out(&format!("\x1b[2m{:>3}\x1b[0m  {short}\n", format!("-{}", i + 1)));
                }
                if self.dirhist.is_empty() {
                    out("no folders yet: cd around first\n");
                }
                0
            }
            "path" => self.path_builtin(&a),
            "z" => {
                if a.first() == Some(&"-l") {
                    for (score, p) in self.dirs.ranked(&a[1..]) {
                        out(&format!("{score:8.1}  {p}\n"));
                    }
                    return 0;
                }
                if a.is_empty() {
                    return self.cd(&crate::expand::home());
                }
                if a.len() == 1 && Path::new(a[0]).is_dir() {
                    return self.cd(a[0]);
                }
                let cwd = self.var("PWD").unwrap_or_default();
                match self.dirs.ranked(&a).into_iter().map(|r| r.1).find(|p| *p != cwd) {
                    Some(p) => {
                        out(&format!("{p}\n"));
                        self.cd(&p)
                    }
                    None => {
                        eprintln!("sob: z: no visited directory matches `{}`", a.join(" "));
                        1
                    }
                }
            }
            "echo" => {
                let (mut nl, mut esc, mut i) = (true, false, 0);
                while let Some(f) = a.get(i).filter(|f| f.len() > 1 && f.starts_with('-') && f[1..].chars().all(|c| "neE".contains(c))) {
                    for c in f[1..].chars() {
                        match c {
                            'n' => nl = false,
                            'e' => esc = true,
                            _ => esc = false,
                        }
                    }
                    i += 1;
                }
                let mut s = a[i..].join(" ");
                if esc {
                    let (t, stop) = echo_escapes(&s);
                    s = t;
                    if stop {
                        nl = false;
                    }
                }
                if nl {
                    s.push('\n');
                }
                out(&s);
                0
            }
            "exit" => {
                let n = a.first().and_then(|s| s.parse().ok()).unwrap_or(self.status);
                if self.interactive && self.jobs.iter().any(|j| j.stopped()) && !self.vars.contains_key("__sob_exit_warned") {
                    eprintln!("sob: there are stopped jobs (exit again to leave anyway)");
                    self.set_var("__sob_exit_warned", "1");
                    return 1;
                }
                self.flow = Flow::Exit(n);
                n
            }
            "export" => {
                if a.is_empty() || a == ["-p"] {
                    let mut v: Vec<_> = self.exported.iter().filter_map(|k| self.vars.get(k).map(|v| (k.clone(), v.clone()))).collect();
                    v.sort();
                    for (k, val) in v {
                        out(&format!("export {k}={}\n", quote(&val)));
                    }
                    return 0;
                }
                let unexport = a.first() == Some(&"-n");
                let mut st = 0;
                for x in a.iter().skip(unexport as usize) {
                    let (k, v) = match x.split_once('=') {
                        Some((k, v)) => (k, Some(v)),
                        None => (*x, None),
                    };
                    if !is_name(k) {
                        eprintln!("sob: export: `{k}` is not a valid name");
                        st = 1;
                        continue;
                    }
                    if let Some(v) = v {
                        self.set_var(k, v);
                    }
                    if unexport {
                        self.exported.remove(k);
                    } else {
                        self.export(k);
                    }
                }
                st
            }
            "unset" => {
                let funcs = a.first() == Some(&"-f");
                for x in a.iter().skip(if funcs || a.first() == Some(&"-v") { 1 } else { 0 }) {
                    if funcs {
                        self.funcs.remove(*x);
                    } else {
                        self.unset_var(x);
                    }
                }
                0
            }
            "local" => {
                if self.scopes.is_empty() {
                    eprintln!("sob: local: only inside a function");
                    return 1;
                }
                for x in &a {
                    let (k, v) = x.split_once('=').map(|(k, v)| (k, Some(v))).unwrap_or((x, None));
                    let prev = self.vars.get(k).cloned();
                    let scope = self.scopes.last_mut().unwrap();
                    if !scope.iter().any(|(n, _)| n == k) {
                        scope.push((k.to_string(), prev));
                    }
                    self.set_var(k, v.unwrap_or(""));
                }
                0
            }
            "alias" => {
                if a.is_empty() {
                    for (k, v) in &self.aliases {
                        out(&format!("alias {k}={}\n", quote(v)));
                    }
                    return 0;
                }
                let mut st = 0;
                for x in &a {
                    match x.split_once('=') {
                        Some((k, v)) => {
                            self.aliases.insert(k.to_string(), v.to_string());
                        }
                        None => match self.aliases.get(*x) {
                            Some(v) => out(&format!("alias {x}={}\n", quote(v))),
                            None => {
                                eprintln!("sob: alias: {x}: not found");
                                st = 1;
                            }
                        },
                    }
                }
                st
            }
            "unalias" => {
                if a.first() == Some(&"-a") {
                    self.aliases.clear();
                }
                for x in a.iter().filter(|x| **x != "-a") {
                    self.aliases.remove(*x);
                }
                0
            }
            "source" | "." => {
                let Some(f) = a.first() else {
                    eprintln!("sob: source: file name needed");
                    return 2;
                };
                self.source(f, &args[1..])
            }
            "eval" => {
                let src = a.join(" ");
                self.run_str(&src)
            }
            "jobs" => {
                self.reap(false);
                let n = self.jobs.len();
                for (i, j) in self.jobs.iter().enumerate() {
                    if a.first() == Some(&"-p") {
                        out(&format!("{}\n", j.pgid));
                    } else {
                        let mark = if i + 1 == n { "+" } else if i + 2 == n { "-" } else { " " };
                        out(&format!("[{}]{mark}  {:8} {}\n", j.id, if j.stopped() { "stopped" } else { "running" }, j.text));
                    }
                }
                0
            }
            "fg" | "bg" => {
                if !self.jobctl {
                    eprintln!("sob: {}: no job control here", argv[0]);
                    return 1;
                }
                let Some(i) = job_arg(self, args.first()) else {
                    eprintln!("sob: {}: no such job", argv[0]);
                    return 1;
                };
                let mut job = self.jobs.remove(i);
                for p in &mut job.procs {
                    p.stopped = false;
                }
                unsafe { libc::kill(-job.pgid, libc::SIGCONT) };
                if argv[0] == "bg" {
                    eprintln!("[{}]  {} &", job.id, job.text);
                    self.jobs.push(job);
                    0
                } else {
                    eprintln!("{}", job.text);
                    self.wait_fg(job)
                }
            }
            "wait" => {
                let targets: Vec<usize> = if a.is_empty() {
                    (0..self.jobs.len()).collect()
                } else {
                    a.iter()
                        .filter_map(|x| {
                            if x.starts_with('%') {
                                job_arg(self, Some(&x.to_string()))
                            } else {
                                let pid: i32 = x.parse().ok()?;
                                self.jobs.iter().position(|j| j.procs.iter().any(|p| p.pid == pid))
                            }
                        })
                        .collect()
                };
                let mut st = 0;
                for i in targets {
                    for p in self.jobs[i].procs.iter_mut().filter(|p| p.done.is_none()) {
                        let mut raw = 0;
                        while unsafe { libc::waitpid(p.pid, &mut raw, 0) } == -1 {
                            if std::io::Error::last_os_error().raw_os_error() != Some(libc::EINTR) {
                                break;
                            }
                        }
                        p.done = Some(if libc::WIFEXITED(raw) { libc::WEXITSTATUS(raw) } else { 128 + libc::WTERMSIG(raw) });
                    }
                    st = self.jobs[i].status();
                }
                self.reap(false);
                st
            }
            "kill" => {
                if a.first() == Some(&"-l") {
                    out(&format!("{}\n", SIGNALS.iter().map(|(n, s)| format!("{s}) {n}")).collect::<Vec<_>>().join("  ")));
                    return 0;
                }
                let mut sig = libc::SIGTERM;
                let mut rest = &a[..];
                if let Some(f) = a.first().and_then(|f| f.strip_prefix('-')) {
                    let f = if f == "s" {
                        rest = &rest[1..];
                        a.get(1).copied().unwrap_or("")
                    } else {
                        f
                    };
                    let name = f.trim_start_matches("SIG").to_uppercase();
                    sig = match f.parse::<i32>().ok().or_else(|| SIGNALS.iter().find(|(n, _)| *n == name).map(|s| s.1)) {
                        Some(s) => s,
                        None => {
                            eprintln!("sob: kill: unknown signal {f}");
                            return 1;
                        }
                    };
                    rest = &rest[1..];
                }
                let mut st = 0;
                for t in rest {
                    let pid = if t.starts_with('%') {
                        match job_arg(self, Some(&t.to_string())) {
                            Some(i) => -self.jobs[i].pgid,
                            None => {
                                eprintln!("sob: kill: {t}: no such job");
                                st = 1;
                                continue;
                            }
                        }
                    } else {
                        match t.parse::<i32>() {
                            Ok(p) => p,
                            Err(_) => {
                                eprintln!("sob: kill: {t}: not a pid or %job");
                                st = 1;
                                continue;
                            }
                        }
                    };
                    if unsafe { libc::kill(pid, sig) } != 0 {
                        eprintln!("sob: kill: {t}: {}", std::io::Error::last_os_error());
                        st = 1;
                    } else if pid < 0 && sig != libc::SIGCONT && sig != libc::SIGSTOP {
                        // a stopped job needs SIGCONT to see the signal
                        unsafe { libc::kill(pid, libc::SIGCONT) };
                    }
                }
                st
            }
            "type" => {
                let mut st = 0;
                for n in &a {
                    if let Some(v) = self.aliases.get(*n) {
                        out(&format!("{n} is an alias for {v}\n"));
                    } else if self.funcs.contains_key(*n) {
                        out(&format!("{n} is a function\n"));
                    } else if is_builtin(n) {
                        out(&format!("{n} is a sob builtin\n"));
                    } else if let Some(p) = self.find_exe(n) {
                        out(&format!("{n} is {}\n", p.display()));
                    } else {
                        eprintln!("sob: type: {n}: not found");
                        st = 1;
                    }
                }
                st
            }
            "command" => {
                if a.first() == Some(&"-v") || a.first() == Some(&"-V") {
                    let mut st = 1;
                    for n in &a[1..] {
                        if is_builtin(n) || self.aliases.contains_key(*n) || self.funcs.contains_key(*n) {
                            out(&format!("{n}\n"));
                            st = 0;
                        } else if let Some(p) = self.find_exe(n) {
                            out(&format!("{}\n", p.display()));
                            st = 0;
                        }
                    }
                    return st;
                }
                if a.is_empty() {
                    return 0;
                }
                // run with functions hidden
                let hidden = self.funcs.remove(a[0]);
                let s = Simple { assigns: vec![], words: a.iter().map(|x| Word::lit(x)).collect(), redirs: vec![] };
                let st = self.run_list(&crate::parse::List {
                    items: vec![(
                        crate::parse::AndOr {
                            first: crate::parse::Pipeline { negate: false, cmds: vec![Cmd::Simple(s)], text: a.join(" ") },
                            rest: vec![],
                            text: a.join(" "),
                        },
                        false,
                    )],
                });
                if let Some(f) = hidden {
                    self.funcs.insert(a[0].to_string(), f);
                }
                st
            }
            "history" => {
                let text = std::fs::read_to_string(self.var("SOB_HISTFILE").map(PathBuf::from).unwrap_or_else(history_file)).unwrap_or_default();
                let lines: Vec<&str> = text.lines().collect();
                let n = a.first().and_then(|x| x.parse::<usize>().ok()).unwrap_or(lines.len());
                let start = lines.len().saturating_sub(n);
                let mut o = String::new();
                for (i, l) in lines.iter().enumerate().skip(start) {
                    o.push_str(&format!("{:5}  {}\n", i + 1, l.replace("<\\n>", "\n       ")));
                }
                out(&o);
                0
            }
            "set" => {
                if a.is_empty() {
                    let mut v: Vec<_> = self.vars.iter().filter(|(k, _)| !k.starts_with("__sob")).collect();
                    v.sort();
                    let mut o = String::new();
                    for (k, val) in v {
                        o.push_str(&format!("{k}={}\n", quote(val)));
                    }
                    out(&o);
                    return 0;
                }
                let mut i = 0;
                while let Some(f) = a.get(i) {
                    if *f == "--" {
                        self.args = args[i + 1..].to_vec();
                        return 0;
                    }
                    let (on, flags) = match (f.strip_prefix('-'), f.strip_prefix('+')) {
                        (Some(fl), _) => (true, fl),
                        (_, Some(fl)) => (false, fl),
                        _ => {
                            self.args = args[i..].to_vec();
                            return 0;
                        }
                    };
                    if flags == "o" {
                        let opt = a.get(i + 1).copied().unwrap_or("");
                        match opt {
                            "errexit" => self.opt_errexit = on,
                            "nounset" => self.opt_nounset = on,
                            "xtrace" => self.opt_xtrace = on,
                            "pipefail" | "vi" | "emacs" => {}
                            _ => eprintln!("sob: set: unknown option {opt}"),
                        }
                        i += 2;
                        continue;
                    }
                    for c in flags.chars() {
                        match c {
                            'e' => self.opt_errexit = on,
                            'u' => self.opt_nounset = on,
                            'x' => self.opt_xtrace = on,
                            _ => {
                                eprintln!("sob: set: unknown flag -{c}");
                                return 2;
                            }
                        }
                    }
                    i += 1;
                }
                0
            }
            "shift" => {
                let n = a.first().and_then(|x| x.parse().ok()).unwrap_or(1usize);
                if n > self.args.len() {
                    return 1;
                }
                self.args.drain(..n);
                0
            }
            "return" => {
                self.status = a.first().and_then(|x| x.parse().ok()).unwrap_or(self.status);
                self.flow = Flow::Return;
                self.status
            }
            "break" | "continue" => {
                let n = a.first().and_then(|x| x.parse().ok()).unwrap_or(1u32).max(1);
                self.flow = if argv[0] == "break" { Flow::Break(n) } else { Flow::Continue(n) };
                0
            }
            "read" => self.read(&a),
            "test" => match test(&a) {
                Ok(b) => (!b) as i32,
                Err(e) => {
                    eprintln!("sob: test: {e}");
                    2
                }
            },
            "[" => {
                if a.last() != Some(&"]") {
                    eprintln!("sob: [: missing `]`");
                    return 2;
                }
                match test(&a[..a.len() - 1]) {
                    Ok(b) => (!b) as i32,
                    Err(e) => {
                        eprintln!("sob: [: {e}");
                        2
                    }
                }
            }
            "trap" => match a.as_slice() {
                [] => {
                    if let Some(t) = &self.on_exit {
                        out(&format!("trap -- {} EXIT\n", quote(t)));
                    }
                    0
                }
                ["-", sigs @ ..] | ["", sigs @ ..] if sigs.contains(&"EXIT") || sigs.contains(&"0") => {
                    self.on_exit = None;
                    0
                }
                [cmd, sigs @ ..] => {
                    for s in sigs {
                        if *s == "EXIT" || *s == "0" {
                            self.on_exit = Some(cmd.to_string());
                        } else {
                            eprintln!("sob: trap: only EXIT is supported (ignoring {s})");
                        }
                    }
                    0
                }
            },
            "umask" => match a.first() {
                None => {
                    let m = unsafe {
                        let m = libc::umask(0);
                        libc::umask(m);
                        m
                    };
                    out(&format!("{m:04o}\n"));
                    0
                }
                Some(m) => match u32::from_str_radix(m, 8) {
                    Ok(m) => {
                        unsafe { libc::umask(m as libc::mode_t) };
                        0
                    }
                    Err(_) => {
                        eprintln!("sob: umask: octal mode expected");
                        1
                    }
                },
            },
            "help" => {
                let mut o = String::from("\x1b[1msob\x1b[0m — the crywm shell\n\n");
                for (_, h) in BUILTINS {
                    o.push_str(&format!("  {h}\n"));
                }
                o.push_str(
                    "\nkeys: Tab complete · → accept suggestion · Ctrl+R search history · Ctrl+Z stop job (fg to resume)\n\
                     typing a directory goes there · config: ~/.config/sob/sobrc\n",
                );
                out(&o);
                0
            }
            other => {
                eprintln!("sob: {other}: builtin not handled");
                1
            }
        }
    }

    fn path_builtin(&mut self, a: &[&str]) -> i32 {
        use crate::paths;
        let cur = self.var("PATH").unwrap_or_default();
        let home = crate::expand::home();
        let pwd = self.var("PWD").unwrap_or_default();
        let set = |sh: &mut Self, p: &str| {
            sh.set_var("PATH", p);
            sh.export("PATH");
        };
        match a.first().copied() {
            None | Some("list") | Some("ls") => {
                let saved = paths::saved();
                for (i, p) in cur.split(':').filter(|p| !p.is_empty()).enumerate() {
                    let missing = !Path::new(p).is_dir();
                    let mark = if saved.iter().any(|s| s == p) { "  \x1b[36msaved\x1b[0m" } else { "" };
                    let note = if missing { "  \x1b[31mmissing\x1b[0m" } else { "" };
                    out(&format!("\x1b[2m{:>3}\x1b[0m  {p}{mark}{note}\n", i + 1));
                }
                0
            }
            Some("add") => {
                let end = a.contains(&"--end");
                let dirs: Vec<String> = a[1..].iter().filter(|x| **x != "--end").map(|d| paths::absolute(d, &pwd, &home)).collect();
                if dirs.is_empty() {
                    eprintln!("usage: path add DIR... [--end]");
                    return 2;
                }
                for d in &dirs {
                    if !Path::new(d).is_dir() {
                        eprintln!("sob: path: {d} isn't a folder (yet). added anyway");
                    }
                }
                let new = if end { paths::merge(&[], &format!("{cur}:{}", dirs.join(":"))) } else { paths::merge(&dirs, &cur) };
                set(self, &new);
                let mut saved = paths::saved();
                for d in &dirs {
                    saved.retain(|s| s != d);
                }
                if end { saved.extend(dirs.iter().cloned()) } else { saved.splice(0..0, dirs.iter().cloned()); }
                if let Err(e) = paths::save(&saved) {
                    eprintln!("sob: path: added for now, but couldn't save it: {e}");
                    return 1;
                }
                out(&format!("added {} (saved, new shells get it too)\n", dirs.join(" ")));
                0
            }
            Some("rm") | Some("remove") => {
                let Some(what) = a.get(1) else {
                    eprintln!("usage: path rm DIR|NUMBER");
                    return 2;
                };
                let w = if what.parse::<usize>().is_ok() { what.to_string() } else { paths::absolute(what, &pwd, &home) };
                let (new, gone) = paths::remove(&cur, &w);
                let Some(gone) = gone else {
                    eprintln!("sob: path: {what} isn't in PATH");
                    return 1;
                };
                set(self, &new);
                let mut saved = paths::saved();
                let n = saved.len();
                saved.retain(|s| *s != gone);
                if saved.len() != n {
                    let _ = paths::save(&saved);
                }
                out(&format!("removed {gone}\n"));
                0
            }
            Some("fix") => {
                let (new, dropped) = paths::fix(&cur);
                set(self, &new);
                if dropped.is_empty() {
                    out("PATH is already tidy\n");
                } else {
                    for d in dropped {
                        out(&format!("dropped {d}\n"));
                    }
                }
                0
            }
            Some("edit") => {
                let f = paths::file();
                if !f.exists() {
                    let _ = paths::save(&paths::saved());
                }
                let ed = self.var("EDITOR").unwrap_or_else(|| "nano".into());
                self.run_str(&format!("{ed} '{}'", f.to_string_lossy()))
            }
            Some(other) => {
                eprintln!("sob: path: no `{other}`. try: path, path add DIR, path rm DIR|N, path fix, path edit");
                2
            }
        }
    }

    pub fn cd(&mut self, target: &str) -> i32 {
        let pwd = self.var("PWD").map(PathBuf::from).or_else(|| std::env::current_dir().ok()).unwrap_or_else(|| "/".into());
        let mut dest = normalize(&pwd.join(target));
        if std::env::set_current_dir(&dest).is_err() {
            // `..` across a symlink: fall back to the physical path
            if let Err(e) = std::env::set_current_dir(target) {
                let why = if Path::new(target).exists() && !Path::new(target).is_dir() { "not a directory".to_string() } else { e.kind().to_string().replace('_', " ") };
                eprintln!("sob: cd: {target}: {why}");
                return 1;
            }
            dest = std::env::current_dir().unwrap_or(dest);
        }
        let d = dest.to_string_lossy().into_owned();
        let old = pwd.to_string_lossy().into_owned();
        if old != d {
            self.dirhist.retain(|x| *x != old);
            self.dirhist.insert(0, old.clone());
            self.dirhist.retain(|x| *x != d);
            self.dirhist.truncate(50);
        }
        self.set_var("OLDPWD", &pwd.to_string_lossy());
        self.set_var("PWD", &d);
        self.export("OLDPWD");
        self.export("PWD");
        if self.interactive {
            self.dirs.visit(&d);
        }
        0
    }

    pub fn source(&mut self, file: &str, args: &[String]) -> i32 {
        let path = if file.contains('/') { Some(PathBuf::from(file)) } else { Some(PathBuf::from(file)).filter(|p| p.exists()).or_else(|| self.find_exe(file)) };
        let Some(text) = path.and_then(|p| std::fs::read_to_string(p).ok()) else {
            eprintln!("sob: source: {file}: can't read");
            return 1;
        };
        let saved = (!args.is_empty()).then(|| std::mem::replace(&mut self.args, args.to_vec()));
        let st = self.run_str(&text);
        if let Some(s) = saved {
            self.args = s;
        }
        if self.flow == Flow::Return {
            self.flow = Flow::Normal;
        }
        st
    }

    fn read(&mut self, a: &[&str]) -> i32 {
        let mut raw = false;
        let mut names = vec![];
        let mut i = 0;
        while i < a.len() {
            match a[i] {
                "-r" => raw = true,
                "-p" => {
                    i += 1;
                    eprint!("{}", a.get(i).unwrap_or(&""));
                    flush();
                }
                n => names.push(n.to_string()),
            }
            i += 1;
        }
        if names.is_empty() {
            names.push("REPLY".into());
        }
        // byte at a time, so we never eat input meant for the next command
        let mut line = Vec::new();
        let mut got_eof = true;
        loop {
            let mut b = [0u8];
            let n = unsafe { libc::read(0, b.as_mut_ptr().cast(), 1) };
            if n <= 0 {
                break;
            }
            if b[0] == b'\n' {
                if !raw && line.last() == Some(&b'\\') {
                    line.pop();
                    continue;
                }
                got_eof = false;
                break;
            }
            line.push(b[0]);
        }
        let mut s = String::from_utf8_lossy(&line).into_owned();
        if !raw {
            s = s.replace("\\\\", "\x00").replace('\\', "").replace('\x00', "\\");
        }
        let mut rest = s.trim_start();
        for (k, name) in names.iter().enumerate() {
            if k + 1 == names.len() {
                self.set_var(name, rest.trim_end());
            } else {
                let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
                self.set_var(name, &rest[..end]);
                rest = rest[end..].trim_start();
            }
        }
        if got_eof && line.is_empty() {
            1
        } else {
            0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tests() {
        assert_eq!(test(&["a", "=", "a"]), Ok(true));
        assert_eq!(test(&["!", "-z", "x"]), Ok(true));
        assert_eq!(test(&["3", "-lt", "10"]), Ok(true));
        assert_eq!(test(&["-d", "/", "-a", "-f", "/nonexistent"]), Ok(false));
        assert_eq!(test(&["-d", "/nonexistent", "-o", "-n", "x"]), Ok(true));
        assert_eq!(test(&[""]), Ok(false));
        assert_eq!(levenshtein("gti", "git"), 2);
        assert_eq!(levenshtein("sl", "ls"), 2);
        assert_eq!(levenshtein("carg", "cargo"), 1);
        assert_eq!(normalize(Path::new("/a/b/../c/./d")), PathBuf::from("/a/c/d"));
        assert_eq!(normalize(Path::new("/..")), PathBuf::from("/"));
    }
}
