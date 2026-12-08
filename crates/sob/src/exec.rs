//! Running commands: fork/exec, pipelines, redirections, job control.

use crate::parse::{self, Cmd, List, Pipeline, Redir, RedirKind, Simple};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    ffi::CString,
    io::{Read, Write},
    os::fd::{FromRawFd, IntoRawFd},
    path::{Path, PathBuf},
};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Flow {
    Normal,
    Break(u32),
    Continue(u32),
    Return,
    Exit(i32),
}

#[derive(Debug, Clone)]
pub struct Proc {
    pub pid: i32,
    /// exit status once finished (shell convention: 128+signal)
    pub done: Option<i32>,
    pub stopped: bool,
}

#[derive(Debug, Clone)]
pub struct Job {
    pub id: usize,
    pub pgid: i32,
    pub procs: Vec<Proc>,
    pub text: String,
}

impl Job {
    pub fn finished(&self) -> bool {
        self.procs.iter().all(|p| p.done.is_some())
    }
    pub fn stopped(&self) -> bool {
        !self.finished() && self.procs.iter().all(|p| p.done.is_some() || p.stopped)
    }
    pub fn status(&self) -> i32 {
        self.procs.last().and_then(|p| p.done).unwrap_or(0)
    }
}

pub struct Shell {
    pub name: String,
    pub args: Vec<String>,
    pub vars: HashMap<String, String>,
    pub exported: HashSet<String>,
    pub aliases: BTreeMap<String, String>,
    pub funcs: HashMap<String, Cmd>,
    /// saved values for `local`, one frame per running function
    pub scopes: Vec<Vec<(String, Option<String>)>>,
    pub status: i32,
    pub last_bg: i32,
    pub flow: Flow,
    /// stdin is a terminal and we're the interactive top-level shell
    pub interactive: bool,
    /// process groups + terminal handoff (interactive top-level only)
    pub jobctl: bool,
    pub shell_pgid: i32,
    tmodes: Option<libc::termios>,
    pub jobs: Vec<Job>,
    pub opt_errexit: bool,
    pub opt_nounset: bool,
    pub opt_xtrace: bool,
    pub on_exit: Option<String>,
    pub dirs: crate::z::Dirs,
    /// folders visited this session, newest first (`d`, `cd -N`)
    pub dirhist: Vec<String>,
    /// depth of function calls (for `return` outside a function)
    pub depth: usize,
}

pub fn flush() {
    let _ = std::io::stdout().flush();
    let _ = std::io::stderr().flush();
}

/// Write to stdout, ignoring a closed pipe.
pub fn out(s: &str) {
    let mut o = std::io::stdout().lock();
    let _ = o.write_all(s.as_bytes());
    let _ = o.flush();
}

fn decode(raw: i32) -> (Option<i32>, bool) {
    if libc::WIFEXITED(raw) {
        (Some(libc::WEXITSTATUS(raw)), false)
    } else if libc::WIFSIGNALED(raw) {
        (Some(128 + libc::WTERMSIG(raw)), false)
    } else if libc::WIFSTOPPED(raw) {
        (None, true)
    } else {
        (None, false)
    }
}

pub fn signal_name(sig: i32) -> &'static str {
    match sig {
        libc::SIGHUP => "hangup",
        libc::SIGINT => "interrupt",
        libc::SIGQUIT => "quit",
        libc::SIGILL => "illegal instruction",
        libc::SIGTRAP => "trace trap",
        libc::SIGABRT => "aborted",
        libc::SIGBUS => "bus error",
        libc::SIGFPE => "floating point exception",
        libc::SIGKILL => "killed",
        libc::SIGSEGV => "segmentation fault",
        libc::SIGPIPE => "broken pipe",
        libc::SIGALRM => "alarm",
        libc::SIGTERM => "terminated",
        libc::SIGUSR1 => "user signal 1",
        libc::SIGUSR2 => "user signal 2",
        _ => "signal",
    }
}

pub const SIGNALS: &[(&str, i32)] = &[
    ("HUP", libc::SIGHUP),
    ("INT", libc::SIGINT),
    ("QUIT", libc::SIGQUIT),
    ("KILL", libc::SIGKILL),
    ("USR1", libc::SIGUSR1),
    ("USR2", libc::SIGUSR2),
    ("TERM", libc::SIGTERM),
    ("CONT", libc::SIGCONT),
    ("STOP", libc::SIGSTOP),
    ("TSTP", libc::SIGTSTP),
    ("WINCH", libc::SIGWINCH),
];

const JOB_SIGNALS: &[i32] = &[libc::SIGINT, libc::SIGQUIT, libc::SIGTSTP, libc::SIGTTIN, libc::SIGTTOU];

fn cstr(s: &str) -> CString {
    CString::new(s.replace('\0', "")).unwrap()
}

impl Shell {
    pub fn new(name: String, args: Vec<String>, interactive: bool) -> Shell {
        let mut vars: HashMap<String, String> = std::env::vars().collect();
        let exported: HashSet<String> = vars.keys().cloned().collect();
        let lvl = vars.get("SHLVL").and_then(|v| v.parse::<i32>().ok()).unwrap_or(0) + 1;
        vars.insert("SHLVL".into(), lvl.to_string());
        if let Ok(cwd) = std::env::current_dir() {
            // keep a logical PWD if it still points at the same place
            let keep = vars.get("PWD").is_some_and(|p| Path::new(p).canonicalize().ok() == cwd.canonicalize().ok());
            if !keep {
                vars.insert("PWD".into(), cwd.to_string_lossy().into_owned());
            }
        }
        vars.insert("SOB_VERSION".into(), env!("CARGO_PKG_VERSION").into());
        let mut sh = Shell {
            name,
            args,
            vars,
            exported,
            aliases: BTreeMap::new(),
            funcs: HashMap::new(),
            scopes: vec![],
            status: 0,
            last_bg: 0,
            flow: Flow::Normal,
            interactive,
            jobctl: false,
            shell_pgid: 0,
            tmodes: None,
            jobs: vec![],
            opt_errexit: false,
            opt_nounset: false,
            opt_xtrace: false,
            on_exit: None,
            dirs: crate::z::Dirs::default(),
            dirhist: vec![],
            depth: 0,
        };
        sh.exported.insert("SHLVL".into());
        sh.exported.insert("PWD".into());
        if interactive {
            sh.init_job_control();
        }
        sh
    }

    fn init_job_control(&mut self) {
        unsafe {
            // wait until we're in the foreground
            loop {
                let pg = libc::getpgrp();
                let fg = libc::tcgetpgrp(0);
                if fg == -1 || fg == pg {
                    break;
                }
                libc::kill(-pg, libc::SIGTTIN);
            }
            for &s in JOB_SIGNALS {
                libc::signal(s, libc::SIG_IGN);
            }
            let pid = libc::getpid();
            if libc::getpgrp() != pid {
                libc::setpgid(0, 0);
            }
            self.shell_pgid = libc::getpgrp();
            if libc::tcsetpgrp(0, self.shell_pgid) == 0 {
                self.jobctl = true;
            }
            let mut t: libc::termios = std::mem::zeroed();
            if libc::tcgetattr(0, &mut t) == 0 {
                self.tmodes = Some(t);
            }
        }
    }

    // ───────────── variables ─────────────

    pub fn set_var(&mut self, name: &str, val: &str) {
        self.vars.insert(name.to_string(), val.to_string());
    }

    pub fn unset_var(&mut self, name: &str) {
        self.vars.remove(name);
        self.exported.remove(name);
    }

    pub fn export(&mut self, name: &str) {
        self.exported.insert(name.to_string());
    }

    fn envp(&self, extra: &[(String, String)]) -> Vec<CString> {
        let mut env: BTreeMap<&str, &str> = self.exported.iter().filter_map(|k| self.vars.get(k).map(|v| (k.as_str(), v.as_str()))).collect();
        for (k, v) in extra {
            env.insert(k, v);
        }
        env.iter().map(|(k, v)| cstr(&format!("{k}={v}"))).collect()
    }

    /// PATH lookup.
    pub fn find_exe(&self, name: &str) -> Option<PathBuf> {
        if name.contains('/') {
            let p = PathBuf::from(name);
            return p.is_file().then_some(p);
        }
        let path = self.vars.get("PATH").cloned().unwrap_or_else(|| "/usr/local/bin:/usr/bin:/bin".into());
        path.split(':').filter(|d| !d.is_empty()).map(|d| Path::new(d).join(name)).find(|p| is_exe(p))
    }

    // ───────────── running ─────────────

    /// Parse and run source text.
    pub fn run_str(&mut self, src: &str) -> i32 {
        let aliases = self.aliases.clone();
        match parse::parse_with_aliases(src, &|n| aliases.get(n).cloned()) {
            Ok(list) => self.run_list(&list),
            Err(e) => {
                eprintln!("sob: {e}");
                self.status = 2;
                2
            }
        }
    }

    pub fn run_list(&mut self, l: &List) -> i32 {
        for (ao, bg) in &l.items {
            if self.flow != Flow::Normal {
                break;
            }
            self.status = if *bg {
                let p = if ao.rest.is_empty() {
                    ao.first.clone()
                } else {
                    let sub = Cmd::Sub(List { items: vec![(ao.clone(), false)] }, vec![]);
                    Pipeline { negate: false, cmds: vec![sub], text: ao.text.clone() }
                };
                self.launch(&p.cmds, &p.text, true)
            } else {
                self.run_andor(ao)
            };
            if self.opt_errexit && self.status != 0 && self.flow == Flow::Normal && !self.interactive {
                self.flow = Flow::Exit(self.status);
            }
        }
        self.status
    }

    fn run_andor(&mut self, ao: &parse::AndOr) -> i32 {
        let mut s = self.run_pipeline(&ao.first);
        for (and, p) in &ao.rest {
            if self.flow != Flow::Normal {
                break;
            }
            if (*and && s == 0) || (!*and && s != 0) {
                s = self.run_pipeline(p);
            }
        }
        s
    }

    fn run_pipeline(&mut self, p: &Pipeline) -> i32 {
        let s = if p.cmds.len() == 1 { self.run_cmd(&p.cmds[0], &p.text) } else { self.launch(&p.cmds, &p.text, false) };
        self.status = if p.negate { (s == 0) as i32 } else { s };
        self.status
    }

    /// Run one command in this shell (externals and subshells fork).
    fn run_cmd(&mut self, c: &Cmd, text: &str) -> i32 {
        match c {
            Cmd::Simple(s) => self.run_simple(s, false, text),
            Cmd::Sub(..) => self.launch(std::slice::from_ref(c), text, false),
            _ => self.run_compound(c),
        }
    }

    fn run_compound(&mut self, c: &Cmd) -> i32 {
        match c {
            Cmd::Simple(s) => self.run_simple(s, true, ""),
            Cmd::Sub(l, r) | Cmd::Group(l, r) => self.with_redirs(r, |sh| sh.run_list(l)),
            Cmd::If { arms, otherwise, redirs } => self.with_redirs(redirs, |sh| {
                for (cond, body) in arms {
                    let c = sh.run_list(cond);
                    if sh.flow != Flow::Normal {
                        return c;
                    }
                    if c == 0 {
                        return sh.run_list(body);
                    }
                }
                match otherwise {
                    Some(l) => sh.run_list(l),
                    None => 0,
                }
            }),
            Cmd::For { var, words, body, redirs } => self.with_redirs(redirs, |sh| {
                let items: Vec<String> = match words {
                    Some(ws) => ws.iter().flat_map(|w| sh.expand(w)).collect(),
                    None => sh.args.clone(),
                };
                let mut st = 0;
                for it in items {
                    sh.set_var(var, &it);
                    st = sh.run_list(body);
                    if sh.loop_flow() {
                        break;
                    }
                }
                st
            }),
            Cmd::While { cond, body, until, redirs } => self.with_redirs(redirs, |sh| {
                let mut st = 0;
                loop {
                    let c = sh.run_list(cond);
                    if sh.flow != Flow::Normal || (c == 0) == *until {
                        break;
                    }
                    st = sh.run_list(body);
                    if sh.loop_flow() {
                        break;
                    }
                }
                st
            }),
            Cmd::Func { name, body } => {
                self.funcs.insert(name.clone(), (**body).clone());
                0
            }
        }
    }

    /// After a loop body: consume break/continue. true = leave the loop.
    fn loop_flow(&mut self) -> bool {
        match self.flow {
            Flow::Break(n) => {
                self.flow = if n > 1 { Flow::Break(n - 1) } else { Flow::Normal };
                true
            }
            Flow::Continue(n) if n > 1 => {
                self.flow = Flow::Continue(n - 1);
                true
            }
            Flow::Continue(_) => {
                self.flow = Flow::Normal;
                false
            }
            Flow::Normal => false,
            _ => true,
        }
    }

    fn run_simple(&mut self, s: &Simple, in_child: bool, text: &str) -> i32 {
        self.status = 0;
        let mut argv: Vec<String> = vec![];
        for w in &s.words {
            argv.extend(self.expand(w));
        }
        let assigns: Vec<(String, String)> = s.assigns.iter().map(|(k, w)| (k.clone(), self.expand_str(w))).collect();
        let sub_status = self.status;
        if self.opt_xtrace {
            let a: Vec<String> = assigns.iter().map(|(k, v)| format!("{k}={}", quote(v))).chain(argv.iter().map(|a| quote(a))).collect();
            eprintln!("+ {}", a.join(" "));
        }
        if argv.is_empty() {
            for (k, v) in &assigns {
                self.set_var(k, v);
            }
            return self.with_redirs(&s.redirs, |_| sub_status);
        }
        let name = argv[0].clone();

        if let Some(body) = self.funcs.get(&name).cloned() {
            return self.call_func(&body, &argv, &s.redirs);
        }
        if name == "exec" {
            return self.builtin_exec(&argv[1..], &s.redirs, &assigns);
        }
        if crate::builtins::is_builtin(&name) {
            // prefix assignments apply only while the builtin runs
            let saved: Vec<(String, Option<String>)> = assigns.iter().map(|(k, _)| (k.clone(), self.vars.get(k).cloned())).collect();
            for (k, v) in &assigns {
                self.set_var(k, v);
            }
            let st = self.with_redirs(&s.redirs, |sh| sh.builtin(&argv));
            for (k, v) in saved {
                match v {
                    Some(v) => self.set_var(&k, &v),
                    None => {
                        self.vars.remove(&k);
                    }
                }
            }
            return st;
        }

        let Some(path) = self.find_exe(&name) else {
            // auto-cd: typing a directory goes there
            if self.interactive && argv.len() == 1 && s.redirs.is_empty() && Path::new(&name).is_dir() {
                return self.builtin(&["cd".into(), name]);
            }
            if Path::new(&name).is_dir() {
                eprintln!("sob: {name}: is a directory");
                return 126;
            }
            if name.contains('/') {
                eprintln!("sob: {name}: no such file");
            } else {
                let hint = crate::builtins::did_you_mean(self, &name).map(|s| format!(" (did you mean `{s}`?)")).unwrap_or_default();
                eprintln!("sob: command not found: {name}{hint}");
            }
            return 127;
        };

        if in_child {
            if let Err(e) = self.apply_redirs(&s.redirs) {
                eprintln!("sob: {e}");
                return 1;
            }
            return self.exec(&path, &argv, &assigns);
        }

        flush();
        let pid = unsafe { libc::fork() };
        if pid < 0 {
            eprintln!("sob: fork failed");
            return 1;
        }
        if pid == 0 {
            self.child_setup(0, true);
            if let Err(e) = self.apply_redirs(&s.redirs) {
                eprintln!("sob: {e}");
                unsafe { libc::_exit(1) }
            }
            let st = self.exec(&path, &argv, &assigns);
            unsafe { libc::_exit(st) }
        }
        if self.jobctl {
            unsafe { libc::setpgid(pid, pid) };
        }
        let job = Job { id: 0, pgid: pid, procs: vec![Proc { pid, done: None, stopped: false }], text: if text.is_empty() { argv.join(" ") } else { text.to_string() } };
        self.wait_fg(job)
    }

    fn call_func(&mut self, body: &Cmd, argv: &[String], redirs: &[Redir]) -> i32 {
        if self.depth > 200 {
            eprintln!("sob: {}: too much recursion", argv[0]);
            return 1;
        }
        let saved_args = std::mem::replace(&mut self.args, argv[1..].to_vec());
        self.scopes.push(vec![]);
        self.depth += 1;
        let st = self.with_redirs(redirs, |sh| sh.run_compound(body));
        self.depth -= 1;
        for (k, v) in self.scopes.pop().unwrap_or_default().into_iter().rev() {
            match v {
                Some(v) => self.set_var(&k, &v),
                None => {
                    self.vars.remove(&k);
                }
            }
        }
        self.args = saved_args;
        if self.flow == Flow::Return {
            self.flow = Flow::Normal;
            return self.status;
        }
        st
    }

    fn builtin_exec(&mut self, argv: &[String], redirs: &[Redir], assigns: &[(String, String)]) -> i32 {
        if let Err(e) = self.apply_redirs(redirs) {
            eprintln!("sob: {e}");
            return 1;
        }
        if argv.is_empty() {
            return 0;
        }
        let Some(path) = self.find_exe(&argv[0]) else {
            eprintln!("sob: exec: {}: not found", argv[0]);
            return 127;
        };
        self.restore_signals();
        self.exec(&path, argv, assigns)
    }

    /// execve; only returns on failure.
    fn exec(&self, path: &Path, argv: &[String], assigns: &[(String, String)]) -> i32 {
        let p = cstr(&path.to_string_lossy());
        let args: Vec<CString> = argv.iter().map(|a| cstr(a)).collect();
        let env = self.envp(assigns);
        let mut ap: Vec<*const libc::c_char> = args.iter().map(|a| a.as_ptr()).collect();
        ap.push(std::ptr::null());
        let mut ep: Vec<*const libc::c_char> = env.iter().map(|a| a.as_ptr()).collect();
        ep.push(std::ptr::null());
        flush();
        unsafe { libc::execve(p.as_ptr(), ap.as_ptr(), ep.as_ptr()) };
        let err = std::io::Error::last_os_error();
        if err.raw_os_error() == Some(libc::ENOEXEC) {
            // a script without #!: run it with /bin/sh
            let sh = cstr("/bin/sh");
            let mut a2: Vec<*const libc::c_char> = vec![sh.as_ptr(), p.as_ptr()];
            a2.extend(args.iter().skip(1).map(|a| a.as_ptr()));
            a2.push(std::ptr::null());
            unsafe { libc::execve(sh.as_ptr(), a2.as_ptr(), ep.as_ptr()) };
        }
        eprintln!("sob: {}: {}", argv[0], err.kind().to_string().replace('_', " "));
        if err.kind() == std::io::ErrorKind::NotFound {
            127
        } else {
            126
        }
    }

    fn restore_signals(&self) {
        unsafe {
            for &s in JOB_SIGNALS.iter().chain(&[libc::SIGPIPE, libc::SIGCHLD]) {
                libc::signal(s, libc::SIG_DFL);
            }
        }
    }

    /// In a freshly forked child: process group, terminal, signals.
    fn child_setup(&mut self, pgid: i32, fg: bool) {
        if self.jobctl {
            unsafe {
                let pid = libc::getpid();
                libc::setpgid(pid, if pgid == 0 { pid } else { pgid });
                if fg {
                    libc::tcsetpgrp(0, libc::getpgrp());
                }
            }
        }
        self.restore_signals();
        self.interactive = false;
        self.jobctl = false;
        self.jobs.clear();
    }

    /// Fork every command of a pipeline into one process group.
    fn launch(&mut self, cmds: &[Cmd], text: &str, bg: bool) -> i32 {
        flush();
        let mut pgid = 0;
        let mut procs = vec![];
        let mut prev_read: Option<i32> = None;
        for (i, c) in cmds.iter().enumerate() {
            let last = i + 1 == cmds.len();
            let mut fds = [-1, -1];
            if !last && unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) } != 0 {
                eprintln!("sob: pipe failed");
                return 1;
            }
            let pid = unsafe { libc::fork() };
            if pid < 0 {
                eprintln!("sob: fork failed");
                break;
            }
            if pid == 0 {
                self.child_setup(pgid, !bg);
                unsafe {
                    if let Some(r) = prev_read {
                        libc::dup2(r, 0);
                        libc::close(r);
                    }
                    if !last {
                        libc::dup2(fds[1], 1);
                        libc::close(fds[1]);
                        libc::close(fds[0]);
                    }
                }
                let st = self.run_compound(c);
                let st = match self.flow {
                    Flow::Exit(n) => n,
                    _ => st,
                };
                flush();
                unsafe { libc::_exit(st) }
            }
            if pgid == 0 {
                pgid = pid;
            }
            if self.jobctl {
                unsafe { libc::setpgid(pid, pgid) };
            }
            unsafe {
                if let Some(r) = prev_read {
                    libc::close(r);
                }
                if !last {
                    libc::close(fds[1]);
                }
            }
            prev_read = (!last).then_some(fds[0]);
            procs.push(Proc { pid, done: None, stopped: false });
        }
        if let Some(r) = prev_read {
            unsafe { libc::close(r) };
        }
        let job = Job { id: 0, pgid, procs, text: text.to_string() };
        if bg {
            self.last_bg = job.procs.last().map(|p| p.pid).unwrap_or(0);
            let id = self.next_job_id();
            if self.interactive {
                eprintln!("[{id}] {}", self.last_bg);
            }
            self.jobs.push(Job { id, ..job });
            return 0;
        }
        self.wait_fg(job)
    }

    fn next_job_id(&self) -> usize {
        (1..).find(|i| !self.jobs.iter().any(|j| j.id == *i)).unwrap()
    }

    /// Give the terminal to `job` and wait until it finishes or stops.
    pub fn wait_fg(&mut self, mut job: Job) -> i32 {
        if self.jobctl {
            unsafe { libc::tcsetpgrp(0, job.pgid) };
        }
        for p in job.procs.iter_mut().filter(|p| p.done.is_none()) {
            p.stopped = false;
            loop {
                let mut raw = 0;
                let r = unsafe { libc::waitpid(p.pid, &mut raw, libc::WUNTRACED) };
                if r == -1 {
                    if std::io::Error::last_os_error().raw_os_error() == Some(libc::EINTR) {
                        continue;
                    }
                    p.done = Some(127);
                    break;
                }
                let (done, stopped) = decode(raw);
                p.done = done;
                p.stopped = stopped;
                if done.is_some() || stopped {
                    break;
                }
            }
        }
        if self.jobctl {
            unsafe {
                libc::tcsetpgrp(0, self.shell_pgid);
                if let Some(t) = &self.tmodes {
                    libc::tcsetattr(0, libc::TCSADRAIN, t);
                }
            }
        }
        if job.stopped() {
            if job.id == 0 {
                job.id = self.next_job_id();
            }
            eprintln!("\n[{}]+  stopped  {}", job.id, job.text);
            self.jobs.push(job);
            return 128 + libc::SIGTSTP;
        }
        let st = job.status();
        if st > 128 && self.interactive {
            let sig = st - 128;
            if sig == libc::SIGINT {
                eprintln!();
            } else if sig != libc::SIGPIPE {
                eprintln!("sob: {} ({})", signal_name(sig), job.text);
            }
        }
        st
    }

    /// Collect finished background jobs; print what changed.
    pub fn reap(&mut self, report: bool) {
        for j in self.jobs.iter_mut() {
            for p in j.procs.iter_mut().filter(|p| p.done.is_none()) {
                let mut raw = 0;
                let r = unsafe { libc::waitpid(p.pid, &mut raw, libc::WNOHANG | libc::WUNTRACED | libc::WCONTINUED) };
                if r == p.pid {
                    if libc::WIFCONTINUED(raw) {
                        p.stopped = false;
                    } else {
                        let (d, s) = decode(raw);
                        p.done = d;
                        p.stopped = s;
                    }
                } else if r == -1 {
                    p.done = Some(0);
                }
            }
        }
        let (done, keep): (Vec<Job>, Vec<Job>) = std::mem::take(&mut self.jobs).into_iter().partition(|j| j.finished());
        self.jobs = keep;
        if report {
            for j in done {
                let st = j.status();
                let what = if st == 0 { "done".to_string() } else if st > 128 { signal_name(st - 128).to_string() } else { format!("exit {st}") };
                eprintln!("[{}]  {what}  {}", j.id, j.text);
            }
        }
    }

    // ───────────── redirections ─────────────

    /// Apply redirections permanently (in a child or for `exec`).
    pub fn apply_redirs(&mut self, redirs: &[Redir]) -> Result<(), String> {
        for r in redirs {
            let target = self.expand_str(&r.target);
            let open = |append: bool, read: bool| -> Result<i32, String> {
                let mut o = std::fs::OpenOptions::new();
                if read {
                    o.read(true);
                } else {
                    o.write(true).create(true);
                    if append {
                        o.append(true);
                    } else {
                        o.truncate(true);
                    }
                }
                o.open(&target).map(|f| f.into_raw_fd()).map_err(|e| format!("{target}: {}", e.kind().to_string().replace('_', " ")))
            };
            let fd = match r.kind {
                RedirKind::Out | RedirKind::OutErr => open(false, false)?,
                RedirKind::Append | RedirKind::AppendErr => open(true, false)?,
                RedirKind::In => open(false, true)?,
                RedirKind::Dup => {
                    if target == "-" {
                        unsafe { libc::close(r.fd) };
                        continue;
                    }
                    let n: i32 = target.parse().map_err(|_| format!("{target}: bad file descriptor"))?;
                    if unsafe { libc::dup2(n, r.fd) } < 0 {
                        return Err(format!("{n}: bad file descriptor"));
                    }
                    continue;
                }
                RedirKind::HereStr => unsafe {
                    let fd = libc::memfd_create(c"sob-herestring".as_ptr(), libc::MFD_CLOEXEC);
                    if fd < 0 {
                        return Err("here-string failed".into());
                    }
                    let mut f = std::fs::File::from_raw_fd(fd);
                    let _ = f.write_all(format!("{target}\n").as_bytes());
                    libc::lseek(fd, 0, libc::SEEK_SET);
                    f.into_raw_fd()
                },
            };
            unsafe {
                libc::dup2(fd, r.fd);
                if matches!(r.kind, RedirKind::OutErr | RedirKind::AppendErr) {
                    libc::dup2(fd, 2);
                }
                if fd != r.fd {
                    libc::close(fd);
                }
            }
        }
        Ok(())
    }

    /// Run `f` with redirections applied, then put the fds back.
    pub fn with_redirs(&mut self, redirs: &[Redir], f: impl FnOnce(&mut Shell) -> i32) -> i32 {
        if redirs.is_empty() {
            return f(self);
        }
        flush();
        let mut fds: Vec<i32> = redirs.iter().map(|r| r.fd).collect();
        if redirs.iter().any(|r| matches!(r.kind, RedirKind::OutErr | RedirKind::AppendErr)) {
            fds.push(2);
        }
        fds.sort();
        fds.dedup();
        let saved: Vec<(i32, i32)> = fds.iter().map(|&fd| (fd, unsafe { libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, 10) })).collect();
        let st = match self.apply_redirs(redirs) {
            Ok(()) => f(self),
            Err(e) => {
                eprintln!("sob: {e}");
                1
            }
        };
        flush();
        for (fd, s) in saved {
            unsafe {
                if s >= 0 {
                    libc::dup2(s, fd);
                    libc::close(s);
                } else {
                    libc::close(fd);
                }
            }
        }
        st
    }

    // ───────────── command substitution ─────────────

    pub fn capture(&mut self, src: &str) -> String {
        flush();
        let mut fds = [-1, -1];
        if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) } != 0 {
            return String::new();
        }
        let pid = unsafe { libc::fork() };
        if pid == 0 {
            unsafe {
                libc::dup2(fds[1], 1);
                libc::close(fds[1]);
                libc::close(fds[0]);
            }
            self.restore_signals();
            self.interactive = false;
            self.jobctl = false;
            self.jobs.clear();
            let st = self.run_str(src);
            let st = match self.flow {
                Flow::Exit(n) => n,
                _ => st,
            };
            flush();
            unsafe { libc::_exit(st) }
        }
        unsafe { libc::close(fds[1]) };
        let mut f = unsafe { std::fs::File::from_raw_fd(fds[0]) };
        let mut buf = vec![];
        let _ = f.read_to_end(&mut buf);
        drop(f);
        let mut raw = 0;
        while unsafe { libc::waitpid(pid, &mut raw, 0) } == -1 && std::io::Error::last_os_error().raw_os_error() == Some(libc::EINTR) {}
        self.status = decode(raw).0.unwrap_or(1);
        let mut s = String::from_utf8_lossy(&buf).into_owned();
        while s.ends_with('\n') {
            s.pop();
        }
        s
    }

    /// Run the EXIT trap and leave.
    pub fn exit(&mut self, code: i32) -> ! {
        if let Some(t) = self.on_exit.take() {
            self.flow = Flow::Normal;
            self.run_str(&t);
        }
        self.dirs.save();
        flush();
        std::process::exit(code)
    }
}

pub fn is_exe(p: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

/// Quote for display / re-input if needed.
pub fn quote(s: &str) -> String {
    if !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || "-_./=:,+@%^".contains(c)) {
        s.to_string()
    } else {
        format!("'{}'", s.replace('\'', "'\\''"))
    }
}
