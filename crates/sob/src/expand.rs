//! Word expansion: variables, $(...), $((...)), ~, globs, field splitting.

use crate::{
    exec::Shell,
    parse::{parse_word, Part, Word},
};

/// One field being built: its text and the glob pattern (quoted parts escaped).
#[derive(Default, Clone)]
struct Field {
    text: String,
    pattern: String,
    glob: bool,
    /// produced anything at all (so "" survives as an empty argument)
    touched: bool,
}

impl Field {
    fn push(&mut self, s: &str, quoted: bool) {
        self.touched = true;
        self.text.push_str(s);
        if quoted {
            self.pattern.push_str(&glob::Pattern::escape(s));
        } else {
            if s.contains(['*', '?', '[']) {
                self.glob = true;
            }
            self.pattern.push_str(s);
        }
    }
}

pub fn home() -> String {
    std::env::var("HOME").unwrap_or_else(|_| "/".into())
}

fn user_home(user: &str) -> Option<String> {
    let c = std::ffi::CString::new(user).ok()?;
    unsafe {
        let pw = libc::getpwnam(c.as_ptr());
        if pw.is_null() {
            return None;
        }
        Some(std::ffi::CStr::from_ptr((*pw).pw_dir).to_string_lossy().into_owned())
    }
}

impl Shell {
    pub fn var(&self, name: &str) -> Option<String> {
        match name {
            "?" => Some(self.status.to_string()),
            "$" => Some(std::process::id().to_string()),
            "!" => (self.last_bg != 0).then(|| self.last_bg.to_string()),
            "#" => Some(self.args.len().to_string()),
            "0" => Some(self.name.clone()),
            "@" | "*" => Some(self.args.join(" ")),
            n if n.chars().all(|c| c.is_ascii_digit()) => n.parse::<usize>().ok().and_then(|i| self.args.get(i - 1).cloned()),
            n => self.vars.get(n).cloned().or_else(|| std::env::var(n).ok()),
        }
    }

    /// A word → zero or more arguments.
    pub fn expand(&mut self, w: &Word) -> Vec<String> {
        let mut fields: Vec<Field> = vec![Field::default()];
        for p in &w.0 {
            match p {
                Part::Lit(s, q) => fields.last_mut().unwrap().push(s, *q),
                Part::Tilde(user) => {
                    let h = if user.is_empty() { home() } else { user_home(user).unwrap_or_else(|| format!("~{user}")) };
                    fields.last_mut().unwrap().push(&h, true);
                }
                Part::Var { name, op, quoted } => {
                    // "$@" → one field per argument
                    if name == "@" && *quoted && op.is_none() {
                        let args = self.args.clone();
                        for (i, a) in args.iter().enumerate() {
                            if i > 0 {
                                fields.push(Field::default());
                            }
                            fields.last_mut().unwrap().push(a, true);
                        }
                        fields.last_mut().unwrap().touched |= !args.is_empty();
                        continue;
                    }
                    let v = self.var_op(name, op.as_ref());
                    self.push_value(&mut fields, &v, *quoted);
                }
                Part::Cmd(src, quoted) => {
                    let out = self.capture(src);
                    self.push_value(&mut fields, &out, *quoted);
                }
                Part::Arith(src, quoted) => {
                    // expand $vars inside first
                    let text = self.expand_str(&parse_word(src));
                    let v = match crate::arith::eval(&text, &|n| self.var(n)) {
                        Ok(v) => v.to_string(),
                        Err(e) => {
                            eprintln!("sob: $(({src})): {e}");
                            self.status = 1;
                            String::new()
                        }
                    };
                    self.push_value(&mut fields, &v, *quoted);
                }
            }
        }
        let mut out = vec![];
        for f in fields {
            if f.glob {
                let opts = glob::MatchOptions { require_literal_leading_dot: true, ..Default::default() };
                let mut hits: Vec<String> = glob::glob_with(&f.pattern, opts).map(|g| g.flatten().map(|p| p.to_string_lossy().into_owned()).collect()).unwrap_or_default();
                if !hits.is_empty() {
                    hits.sort();
                    out.extend(hits);
                    continue;
                }
            }
            if f.touched {
                out.push(f.text);
            }
        }
        out
    }

    /// A word → one string (no splitting or globbing), for assignments and redirections.
    pub fn expand_str(&mut self, w: &Word) -> String {
        let mut s = String::new();
        for p in &w.0 {
            match p {
                Part::Lit(t, _) => s.push_str(t),
                Part::Tilde(user) => s.push_str(&if user.is_empty() { home() } else { user_home(user).unwrap_or_else(|| format!("~{user}")) }),
                Part::Var { name, op, .. } => s.push_str(&self.var_op(name, op.as_ref())),
                Part::Cmd(src, _) => s.push_str(&self.capture(src)),
                Part::Arith(src, _) => {
                    let text = self.expand_str(&parse_word(src));
                    s.push_str(&crate::arith::eval(&text, &|n| self.var(n)).map(|v| v.to_string()).unwrap_or_default());
                }
            }
        }
        s
    }

    fn push_value(&mut self, fields: &mut Vec<Field>, v: &str, quoted: bool) {
        if quoted {
            let f = fields.last_mut().unwrap();
            f.push(v, true);
            f.touched = true;
            return;
        }
        // unquoted: split on whitespace
        let starts_ws = v.starts_with(char::is_whitespace);
        let ends_ws = v.ends_with(char::is_whitespace);
        let parts: Vec<&str> = v.split_whitespace().collect();
        if parts.is_empty() {
            if starts_ws && fields.last().is_some_and(|f| f.touched) {
                fields.push(Field::default());
            }
            return;
        }
        for (i, p) in parts.iter().enumerate() {
            if (i > 0 || starts_ws) && fields.last().is_some_and(|f| f.touched) {
                fields.push(Field::default());
            }
            fields.last_mut().unwrap().push(p, false);
        }
        if ends_ws {
            fields.push(Field::default());
        }
    }

    fn var_op(&mut self, name: &str, op: Option<&(String, String)>) -> String {
        let val = self.var(name);
        let Some((op, arg)) = op else {
            if val.is_none() && self.opt_nounset && !matches!(name, "@" | "*" | "#" | "?") {
                eprintln!("sob: {name}: unset variable");
            }
            return val.unwrap_or_default();
        };
        let empty = val.as_deref().is_none_or(str::is_empty);
        let arg_v = |sh: &mut Shell| sh.expand_str(&parse_word(arg));
        match op.as_str() {
            ":-" => if empty { arg_v(self) } else { val.unwrap() },
            "-" => val.unwrap_or_else(|| arg_v(self)),
            ":=" | "=" => {
                if (op == ":=" && empty) || val.is_none() {
                    let v = arg_v(self);
                    self.set_var(name, &v);
                    v
                } else {
                    val.unwrap_or_default()
                }
            }
            ":+" => if empty { String::new() } else { arg_v(self) },
            "+" => if val.is_some() { arg_v(self) } else { String::new() },
            ":?" | "?" => {
                if empty {
                    let msg = arg_v(self);
                    eprintln!("sob: {name}: {}", if msg.is_empty() { "not set" } else { &msg });
                    self.status = 1;
                }
                val.unwrap_or_default()
            }
            // ${x#prefix} / ${x%suffix} (shortest match, glob pattern)
            "#" => {
                let v = val.unwrap_or_default();
                let pat = arg_v(self);
                let p = glob::Pattern::new(&pat).ok();
                (0..=v.len())
                    .filter(|i| v.is_char_boundary(*i))
                    .find(|i| p.as_ref().is_some_and(|p| p.matches(&v[..*i])))
                    .map(|i| v[i..].to_string())
                    .unwrap_or(v)
            }
            "%" => {
                let v = val.unwrap_or_default();
                let pat = arg_v(self);
                let p = glob::Pattern::new(&pat).ok();
                (0..=v.len())
                    .rev()
                    .filter(|i| v.is_char_boundary(*i))
                    .find(|i| p.as_ref().is_some_and(|p| p.matches(&v[*i..])))
                    .map(|i| v[..i].to_string())
                    .unwrap_or(v)
            }
            _ => val.unwrap_or_default(),
        }
    }
}
