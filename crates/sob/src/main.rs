//! sob — the crywm shell.

mod arith;
mod builtins;
mod exec;
mod expand;
mod parse;
mod repl;
mod z;

use exec::{Flow, Shell};
use reedline::{
    default_emacs_keybindings, ColumnarMenu, DefaultHinter, Emacs, FileBackedHistory, KeyCode, KeyModifiers, MenuBuilder, Prompt, PromptEditMode,
    PromptHistorySearch, Reedline, ReedlineEvent, ReedlineMenu, Signal, ValidationResult, Validator,
};
use std::{borrow::Cow, io::IsTerminal, path::PathBuf};

struct Valid;
impl Validator for Valid {
    fn validate(&self, line: &str) -> ValidationResult {
        match parse::parse(line) {
            Err(parse::Error::Incomplete(_)) => ValidationResult::Incomplete,
            _ => ValidationResult::Complete,
        }
    }
}

struct SobPrompt {
    left: String,
    ok: bool,
}
impl Prompt for SobPrompt {
    fn render_prompt_left(&self) -> Cow<'_, str> {
        Cow::Borrowed(&self.left)
    }
    fn render_prompt_right(&self) -> Cow<'_, str> {
        Cow::Borrowed("")
    }
    fn render_prompt_indicator(&self, _: PromptEditMode) -> Cow<'_, str> {
        Cow::Owned(if self.ok { "\x1b[32m ❯ \x1b[0m".into() } else { "\x1b[31m ❯ \x1b[0m".into() })
    }
    fn render_prompt_multiline_indicator(&self) -> Cow<'_, str> {
        Cow::Borrowed("  · ")
    }
    fn render_prompt_history_search_indicator(&self, h: PromptHistorySearch) -> Cow<'_, str> {
        Cow::Owned(format!("(search: {}) ", h.term))
    }
}

fn git_branch(dir: &str) -> Option<String> {
    let mut d = PathBuf::from(dir);
    loop {
        let g = d.join(".git");
        if g.exists() {
            let gd = if g.is_file() {
                let t = std::fs::read_to_string(&g).ok()?;
                d.join(t.trim().strip_prefix("gitdir: ")?)
            } else {
                g
            };
            let head = std::fs::read_to_string(gd.join("HEAD")).ok()?;
            let head = head.trim();
            return Some(head.strip_prefix("ref: refs/heads/").map(String::from).unwrap_or_else(|| head.chars().take(7).collect()));
        }
        if !d.pop() {
            return None;
        }
    }
}

fn prompt(sh: &Shell) -> SobPrompt {
    let pwd = sh.var("PWD").unwrap_or_default();
    let home = expand::home();
    let short = match pwd.strip_prefix(&home) {
        Some(r) if home != "/" => format!("~{r}"),
        _ => pwd.clone(),
    };
    let mut left = format!("\x1b[1;34m{short}\x1b[0m");
    if let Some(b) = git_branch(&pwd) {
        left.push_str(&format!(" \x1b[35m {b}\x1b[0m"));
    }
    if !sh.jobs.is_empty() {
        left.push_str(&format!(" \x1b[33m✦{}\x1b[0m", sh.jobs.len()));
    }
    if sh.status != 0 {
        left.push_str(&format!(" \x1b[31m{}\x1b[0m", sh.status));
    }
    // terminal title + cwd (OSC 2 / OSC 7)
    eprint!("\x1b]2;{short}\x07\x1b]7;file://{}{pwd}\x07", std::env::var("HOSTNAME").unwrap_or_default());
    SobPrompt { left, ok: sh.status == 0 }
}

fn config_dir() -> PathBuf {
    std::env::var("XDG_CONFIG_HOME").map(PathBuf::from).unwrap_or_else(|_| PathBuf::from(expand::home()).join(".config")).join("sob")
}

fn interactive(mut sh: Shell) -> ! {
    let hist = builtins::history_file();
    let _ = std::fs::create_dir_all(hist.parent().unwrap());
    sh.set_var("SOB_HISTFILE", &hist.to_string_lossy());
    sh.dirs = z::Dirs::load(hist.with_file_name("dirs"));
    for (k, v) in [("ls", "ls --color=auto"), ("ll", "ls -lh --color=auto"), ("la", "ls -lAh --color=auto"), ("grep", "grep --color=auto"), ("...", "cd ../..")] {
        sh.aliases.insert(k.into(), v.into());
    }
    let rc = config_dir().join("sobrc");
    if rc.exists() {
        sh.source(&rc.to_string_lossy(), &[]);
    }
    let mut keys = default_emacs_keybindings();
    keys.add_binding(KeyModifiers::NONE, KeyCode::Tab, ReedlineEvent::UntilFound(vec![ReedlineEvent::Menu("completion_menu".into()), ReedlineEvent::MenuNext]));
    let history = FileBackedHistory::with_file(10_000, hist).map(Box::new);
    let known: repl::Shared = Default::default();
    let mut le = Reedline::create()
        .with_completer(Box::new(repl::SobCompleter::new(known.clone())))
        .with_highlighter(Box::new(repl::SobHighlighter { known: known.clone() }))
        .with_quick_completions(true)
        .with_partial_completions(true)
        .with_validator(Box::new(Valid))
        .with_hinter(Box::new(DefaultHinter::default().with_style(nu_ansi_term::Style::new().fg(nu_ansi_term::Color::DarkGray))))
        .with_menu(ReedlineMenu::EngineCompleter(Box::new(ColumnarMenu::default().with_name("completion_menu"))))
        .with_edit_mode(Box::new(Emacs::new(keys)))
        .use_bracketed_paste(true);
    if let Ok(h) = history {
        le = le.with_history(h);
    }
    loop {
        sh.reap(true);
        {
            let mut k = known.lock().unwrap();
            k.aliases = sh.aliases.keys().cloned().collect();
            k.funcs = sh.funcs.keys().cloned().collect();
            k.vars = sh.vars.keys().filter(|v| !v.starts_with("__sob")).cloned().collect();
            k.path = sh.vars.get("PATH").cloned().unwrap_or_default();
            k.home = expand::home();
        }
        let p = prompt(&sh);
        match le.read_line(&p) {
            Ok(Signal::Success(line)) => {
                if line.trim().is_empty() {
                    continue;
                }
                eprint!("\x1b]2;{}\x07", line.lines().next().unwrap_or(""));
                sh.run_str(&line);
                if let Flow::Exit(n) = sh.flow {
                    sh.exit(n);
                }
                sh.flow = Flow::Normal;
                sh.vars.remove("__sob_exit_warned");
            }
            Ok(Signal::CtrlD) => {
                let st = sh.status;
                sh.exit(st);
            }
            Ok(_) => continue,
            Err(e) => {
                eprintln!("sob: {e}");
                sh.exit(1);
            }
        }
    }
}

fn main() {
    let mut args: Vec<String> = std::env::args().collect();
    let argv0 = args.remove(0);
    match args.first().map(String::as_str) {
        Some("--version" | "-V") => return println!("sob {}", env!("CARGO_PKG_VERSION")),
        Some("--help" | "-h") => return println!("sob — the crywm shell\n\n  sob                 interactive\n  sob -c CMD [args]   run CMD\n  sob FILE [args]     run a script"),
        Some("-c") => {
            let cmd = args.get(1).cloned().unwrap_or_default();
            let name = args.get(2).cloned().unwrap_or(argv0);
            let rest = args.iter().skip(3).cloned().collect();
            let mut sh = Shell::new(name, rest, false);
            let st = sh.run_str(&cmd);
            let st = if let Flow::Exit(n) = sh.flow { n } else { st };
            sh.exit(st);
        }
        Some(f) if !f.starts_with('-') => {
            let file = f.to_string();
            let mut sh = Shell::new(file.clone(), args[1..].to_vec(), false);
            let st = sh.source(&file, &[]);
            let st = if let Flow::Exit(n) = sh.flow { n } else { st };
            sh.exit(st);
        }
        _ => {}
    }
    if std::io::stdin().is_terminal() {
        interactive(Shell::new(argv0, vec![], true));
    }
    let mut src = String::new();
    let _ = std::io::Read::read_to_string(&mut std::io::stdin(), &mut src);
    let mut sh = Shell::new(argv0, vec![], false);
    let st = sh.run_str(&src);
    let st = if let Flow::Exit(n) = sh.flow { n } else { st };
    sh.exit(st);
}
