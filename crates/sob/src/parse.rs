//! sob's syntax: sh-style words, quotes, expansions, pipes, redirections,
//! && / || / ; / &, ( subshells ), if / for / while, functions.

use std::fmt;

#[derive(Debug, Clone, PartialEq)]
pub enum Part {
    /// literal text; `quoted` = no globbing or splitting
    Lit(String, bool),
    /// $name / ${name} / ${name:-default}
    Var { name: String, op: Option<(String, String)>, quoted: bool },
    /// $(...) / `...`
    Cmd(String, bool),
    /// $(( ... ))
    Arith(String, bool),
    /// ~ or ~user at the start of a word
    Tilde(String),
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Word(pub Vec<Part>);

impl Word {
    /// The word as plain text if it has no expansions or quotes.
    pub fn plain(&self) -> Option<&str> {
        match self.0.as_slice() {
            [Part::Lit(s, false)] => Some(s),
            _ => None,
        }
    }
    pub fn lit(s: &str) -> Word {
        Word(vec![Part::Lit(s.into(), true)])
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum RedirKind {
    /// >
    Out,
    /// >>
    Append,
    /// <
    In,
    /// n>&m
    Dup,
    /// &>
    OutErr,
    /// &>>
    AppendErr,
    /// <<<
    HereStr,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Redir {
    pub fd: i32,
    pub kind: RedirKind,
    pub target: Word,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Simple {
    pub assigns: Vec<(String, Word)>,
    pub words: Vec<Word>,
    pub redirs: Vec<Redir>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Cmd {
    Simple(Simple),
    /// ( list ) — runs in a child
    Sub(List, Vec<Redir>),
    /// { list; }
    Group(List, Vec<Redir>),
    If { arms: Vec<(List, List)>, otherwise: Option<List>, redirs: Vec<Redir> },
    For { var: String, words: Option<Vec<Word>>, body: List, redirs: Vec<Redir> },
    While { cond: List, body: List, until: bool, redirs: Vec<Redir> },
    Func { name: String, body: Box<Cmd> },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Pipeline {
    pub negate: bool,
    pub cmds: Vec<Cmd>,
    /// source text, for job names
    pub text: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AndOr {
    pub first: Pipeline,
    /// (true = &&, false = ||)
    pub rest: Vec<(bool, Pipeline)>,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct List {
    /// (command, run in background)
    pub items: Vec<(AndOr, bool)>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Error {
    /// more input needed (open quote, trailing |, missing `done`, …)
    Incomplete(String),
    Syntax(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Incomplete(s) => write!(f, "unfinished input: {s}"),
            Error::Syntax(s) => write!(f, "syntax error: {s}"),
        }
    }
}

// ───────────────────────────── lexer ─────────────────────────────

#[derive(Debug, Clone, PartialEq)]
pub enum Tok {
    Word(Word, String),
    Op(&'static str),
    Redir(Option<i32>, &'static str),
}

#[derive(Debug, Clone)]
pub struct Token {
    pub tok: Tok,
    pub start: usize,
    pub end: usize,
}

const OPS: &[&str] = &["&>>", "<<<", "&&", "||", ";;", ">>", ">&", "&>", "|", "&", ";", "(", ")", ">", "<", "\n"];

fn is_op_char(c: char) -> bool {
    matches!(c, '|' | '&' | ';' | '<' | '>' | '(' | ')' | '\n')
}

pub fn is_name(s: &str) -> bool {
    let mut c = s.chars();
    c.next().is_some_and(|f| f.is_ascii_alphabetic() || f == '_') && c.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

struct Lexer<'a> {
    src: &'a str,
    chars: Vec<(usize, char)>,
    i: usize,
}

impl<'a> Lexer<'a> {
    fn peek(&self) -> Option<char> {
        self.chars.get(self.i).map(|c| c.1)
    }
    fn peek_at(&self, k: usize) -> Option<char> {
        self.chars.get(self.i + k).map(|c| c.1)
    }
    fn pos(&self) -> usize {
        self.chars.get(self.i).map(|c| c.0).unwrap_or(self.src.len())
    }
    fn starts_with(&self, s: &str) -> bool {
        self.src[self.pos()..].starts_with(s)
    }

    /// Text up to the matching close paren of a `$(` (we're just past the `(`).
    fn until_paren(&mut self, depth0: usize) -> Result<String, Error> {
        let start = self.pos();
        let mut depth = depth0;
        while let Some(c) = self.peek() {
            match c {
                '\\' => self.i += 1,
                '\'' => {
                    self.i += 1;
                    while self.peek().is_some_and(|c| c != '\'') {
                        self.i += 1;
                    }
                }
                '"' => {
                    self.i += 1;
                    while let Some(c) = self.peek() {
                        if c == '\\' {
                            self.i += 1;
                        } else if c == '"' {
                            break;
                        }
                        self.i += 1;
                    }
                }
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        let s = self.src[start..self.pos()].to_string();
                        self.i += 1;
                        return Ok(s);
                    }
                }
                _ => {}
            }
            self.i += 1;
        }
        Err(Error::Incomplete("missing )".into()))
    }

    fn dollar(&mut self, quoted: bool) -> Result<Part, Error> {
        // at '$'
        self.i += 1;
        match self.peek() {
            Some('(') if self.peek_at(1) == Some('(') => {
                self.i += 2;
                let s = self.until_paren(2)?;
                // the inner text ends with the first ')' of '))'
                let s = s.strip_suffix(')').unwrap_or(&s).to_string();
                Ok(Part::Arith(s, quoted))
            }
            Some('(') => {
                self.i += 1;
                Ok(Part::Cmd(self.until_paren(1)?, quoted))
            }
            Some('{') => {
                self.i += 1;
                let start = self.pos();
                let mut depth = 1;
                while let Some(c) = self.peek() {
                    match c {
                        '{' => depth += 1,
                        '}' => {
                            depth -= 1;
                            if depth == 0 {
                                break;
                            }
                        }
                        _ => {}
                    }
                    self.i += 1;
                }
                if self.peek() != Some('}') {
                    return Err(Error::Incomplete("missing }".into()));
                }
                let inner = self.src[start..self.pos()].to_string();
                self.i += 1;
                let name_end = inner.find(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || "?#$!@*".contains(c))).unwrap_or(inner.len());
                let (name, rest) = inner.split_at(name_end);
                let name = name.to_string();
                if rest.is_empty() {
                    return Ok(Part::Var { name, op: None, quoted });
                }
                for op in [":-", ":=", ":+", ":?", "-", "=", "+", "?", "#", "%"] {
                    if let Some(arg) = rest.strip_prefix(op) {
                        return Ok(Part::Var { name, op: Some((op.into(), arg.into())), quoted });
                    }
                }
                Err(Error::Syntax(format!("bad substitution: ${{{inner}}}")))
            }
            Some(c) if "?$#!@*0123456789".contains(c) => {
                self.i += 1;
                Ok(Part::Var { name: c.to_string(), op: None, quoted })
            }
            Some(c) if c.is_ascii_alphabetic() || c == '_' => {
                let start = self.pos();
                while self.peek().is_some_and(|c| c.is_ascii_alphanumeric() || c == '_') {
                    self.i += 1;
                }
                Ok(Part::Var { name: self.src[start..self.pos()].to_string(), op: None, quoted })
            }
            _ => Ok(Part::Lit("$".into(), quoted)),
        }
    }

    fn backtick(&mut self, quoted: bool) -> Result<Part, Error> {
        self.i += 1;
        let start = self.pos();
        while let Some(c) = self.peek() {
            if c == '\\' {
                self.i += 1;
            } else if c == '`' {
                let s = self.src[start..self.pos()].to_string();
                self.i += 1;
                return Ok(Part::Cmd(s, quoted));
            }
            self.i += 1;
        }
        Err(Error::Incomplete("missing `".into()))
    }

    fn word(&mut self) -> Result<Word, Error> {
        let mut parts: Vec<Part> = vec![];
        let push_lit = |parts: &mut Vec<Part>, s: &str, q: bool| {
            if let Some(Part::Lit(t, tq)) = parts.last_mut() {
                if *tq == q {
                    t.push_str(s);
                    return;
                }
            }
            parts.push(Part::Lit(s.into(), q));
        };
        let at_start = |parts: &Vec<Part>| parts.is_empty();
        while let Some(c) = self.peek() {
            if c.is_whitespace() || is_op_char(c) {
                break;
            }
            match c {
                '\\' => {
                    self.i += 1;
                    match self.peek() {
                        Some('\n') => self.i += 1,
                        Some(n) => {
                            push_lit(&mut parts, &n.to_string(), true);
                            self.i += 1;
                        }
                        None => return Err(Error::Incomplete("line continues".into())),
                    }
                }
                '\'' => {
                    self.i += 1;
                    let start = self.pos();
                    while self.peek().is_some_and(|c| c != '\'') {
                        self.i += 1;
                    }
                    if self.peek().is_none() {
                        return Err(Error::Incomplete("missing '".into()));
                    }
                    let s = self.src[start..self.pos()].to_string();
                    self.i += 1;
                    push_lit(&mut parts, &s, true);
                    if s.is_empty() {
                        parts.push(Part::Lit(String::new(), true));
                    }
                }
                '"' => {
                    self.i += 1;
                    let mut any = false;
                    loop {
                        match self.peek() {
                            None => return Err(Error::Incomplete("missing \"".into())),
                            Some('"') => {
                                self.i += 1;
                                break;
                            }
                            Some('\\') => {
                                self.i += 1;
                                match self.peek() {
                                    Some(n @ ('$' | '`' | '"' | '\\')) => {
                                        push_lit(&mut parts, &n.to_string(), true);
                                        self.i += 1;
                                    }
                                    Some('\n') => self.i += 1,
                                    Some(_) => push_lit(&mut parts, "\\", true),
                                    None => return Err(Error::Incomplete("missing \"".into())),
                                }
                            }
                            Some('$') => {
                                let p = self.dollar(true)?;
                                match p {
                                    Part::Lit(s, _) => push_lit(&mut parts, &s, true),
                                    p => parts.push(p),
                                }
                            }
                            Some('`') => {
                                let p = self.backtick(true)?;
                                parts.push(p);
                            }
                            Some(c) => {
                                push_lit(&mut parts, &c.to_string(), true);
                                self.i += 1;
                            }
                        }
                        any = true;
                    }
                    if !any {
                        parts.push(Part::Lit(String::new(), true));
                    }
                }
                '$' => {
                    let p = self.dollar(false)?;
                    match p {
                        Part::Lit(s, _) => push_lit(&mut parts, &s, false),
                        p => parts.push(p),
                    }
                }
                '`' => {
                    let p = self.backtick(false)?;
                    parts.push(p);
                }
                '~' if at_start(&parts) => {
                    self.i += 1;
                    let start = self.pos();
                    while self.peek().is_some_and(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.') {
                        self.i += 1;
                    }
                    let user = self.src[start..self.pos()].to_string();
                    // only a tilde if followed by / or the end of the word
                    if self.peek().is_none_or(|c| c == '/' || c.is_whitespace() || is_op_char(c) || c == ':') {
                        parts.push(Part::Tilde(user));
                    } else {
                        push_lit(&mut parts, &format!("~{user}"), false);
                    }
                }
                c => {
                    push_lit(&mut parts, &c.to_string(), false);
                    self.i += 1;
                }
            }
        }
        Ok(Word(parts))
    }

    fn tokens(&mut self) -> Result<Vec<Token>, Error> {
        let mut out = vec![];
        loop {
            // blanks and comments
            while self.peek().is_some_and(|c| c == ' ' || c == '\t' || c == '\r') {
                self.i += 1;
            }
            if self.peek() == Some('\\') && self.peek_at(1) == Some('\n') {
                self.i += 2;
                continue;
            }
            let Some(c) = self.peek() else { break };
            let start = self.pos();
            if c == '#' {
                while self.peek().is_some_and(|c| c != '\n') {
                    self.i += 1;
                }
                continue;
            }
            if is_op_char(c) {
                let op = OPS.iter().find(|o| self.starts_with(o)).copied().unwrap_or("\n");
                self.i += op.chars().count();
                let tok = match op {
                    ">" | ">>" | "<" | ">&" | "&>" | "&>>" | "<<<" => Tok::Redir(None, op),
                    _ => Tok::Op(op),
                };
                out.push(Token { tok, start, end: self.pos() });
                continue;
            }
            let w = self.word()?;
            let raw = self.src[start..self.pos()].to_string();
            // `2>file`: a number right before a redirection is its fd
            if let (Some(n), Some(next)) = (w.plain().and_then(|s| s.parse::<i32>().ok()), self.peek()) {
                if next == '>' || next == '<' {
                    let op = OPS.iter().find(|o| self.starts_with(o)).copied().unwrap_or(">");
                    if matches!(op, ">" | ">>" | "<" | ">&") {
                        self.i += op.chars().count();
                        out.push(Token { tok: Tok::Redir(Some(n), op), start, end: self.pos() });
                        continue;
                    }
                }
            }
            out.push(Token { tok: Tok::Word(w, raw), start, end: self.pos() });
        }
        Ok(out)
    }
}

pub fn tokenize(src: &str) -> Result<Vec<Token>, Error> {
    Lexer { src, chars: src.char_indices().collect(), i: 0 }.tokens()
}

/// Parse a single word (used for ${x:-default} and here-strings).
pub fn parse_word(src: &str) -> Word {
    let mut lx = Lexer { src, chars: src.char_indices().collect(), i: 0 };
    let mut parts = vec![];
    // a default may contain spaces: lex word by word, keep spaces as literals
    while lx.peek().is_some() {
        if lx.peek().is_some_and(|c| c.is_whitespace() || is_op_char(c)) {
            parts.push(Part::Lit(lx.peek().unwrap().to_string(), true));
            lx.i += 1;
            continue;
        }
        match lx.word() {
            Ok(w) => parts.extend(w.0),
            Err(_) => {
                parts.push(Part::Lit(src[lx.pos()..].to_string(), true));
                break;
            }
        }
    }
    Word(parts)
}

// ───────────────────────────── parser ─────────────────────────────

const RESERVED: &[&str] = &["if", "then", "elif", "else", "fi", "for", "in", "do", "done", "while", "until", "{", "}", "!"];

struct Parser<'a> {
    src: &'a str,
    toks: Vec<Token>,
    i: usize,
}

impl<'a> Parser<'a> {
    fn peek(&self) -> Option<&Tok> {
        self.toks.get(self.i).map(|t| &t.tok)
    }
    fn is_op(&self, op: &str) -> bool {
        matches!(self.peek(), Some(Tok::Op(o)) if *o == op)
    }
    /// next token is the reserved word `kw` (in command position)
    fn is_kw(&self, kw: &str) -> bool {
        matches!(self.peek(), Some(Tok::Word(w, _)) if w.plain() == Some(kw))
    }
    fn skip_newlines(&mut self) {
        while self.is_op("\n") || self.is_op(";") {
            self.i += 1;
        }
    }
    fn skip_nl_only(&mut self) {
        while self.is_op("\n") {
            self.i += 1;
        }
    }
    fn expect_kw(&mut self, kw: &str) -> Result<(), Error> {
        self.skip_newlines();
        if self.is_kw(kw) {
            self.i += 1;
            Ok(())
        } else if self.peek().is_none() {
            Err(Error::Incomplete(format!("expected `{kw}`")))
        } else {
            Err(Error::Syntax(format!("expected `{kw}`")))
        }
    }
    fn pos(&self) -> usize {
        self.toks.get(self.i).map(|t| t.start).unwrap_or(self.src.len())
    }
    fn prev_end(&self) -> usize {
        self.i.checked_sub(1).and_then(|k| self.toks.get(k)).map(|t| t.end).unwrap_or(0)
    }

    /// A list, stopping at any of `stops` (reserved words) or `)`.
    fn list(&mut self, stops: &[&str]) -> Result<List, Error> {
        let mut list = List::default();
        loop {
            self.skip_newlines();
            match self.peek() {
                None => break,
                Some(Tok::Op(")")) => break,
                Some(Tok::Word(w, _)) if w.plain().is_some_and(|p| stops.contains(&p)) => break,
                _ => {}
            }
            let ao = self.and_or()?;
            let bg = if self.is_op("&") {
                self.i += 1;
                true
            } else {
                if self.is_op(";") || self.is_op("\n") {
                    self.i += 1;
                } else if !(self.peek().is_none()
                    || self.is_op(")")
                    || matches!(self.peek(), Some(Tok::Word(w, _)) if w.plain().is_some_and(|p| stops.contains(&p))))
                {
                    return Err(Error::Syntax(format!("unexpected `{}`", self.tok_text())));
                }
                false
            };
            list.items.push((ao, bg));
        }
        Ok(list)
    }

    fn tok_text(&self) -> String {
        self.toks.get(self.i).map(|t| self.src[t.start..t.end].to_string()).unwrap_or_default()
    }

    fn and_or(&mut self) -> Result<AndOr, Error> {
        let start = self.pos();
        let first = self.pipeline()?;
        let mut rest = vec![];
        loop {
            let and = if self.is_op("&&") {
                true
            } else if self.is_op("||") {
                false
            } else {
                break;
            };
            self.i += 1;
            self.skip_nl_only();
            if self.peek().is_none() {
                return Err(Error::Incomplete(format!("command after `{}`", if and { "&&" } else { "||" })));
            }
            rest.push((and, self.pipeline()?));
        }
        let text = self.src[start..self.prev_end()].trim().to_string();
        Ok(AndOr { first, rest, text })
    }

    fn pipeline(&mut self) -> Result<Pipeline, Error> {
        let start = self.pos();
        let negate = if self.is_kw("!") {
            self.i += 1;
            true
        } else {
            false
        };
        let mut cmds = vec![self.command()?];
        while self.is_op("|") {
            self.i += 1;
            self.skip_nl_only();
            if self.peek().is_none() {
                return Err(Error::Incomplete("command after `|`".into()));
            }
            cmds.push(self.command()?);
        }
        let text = self.src[start..self.prev_end()].trim().to_string();
        Ok(Pipeline { negate, cmds, text })
    }

    fn redirs(&mut self, out: &mut Vec<Redir>) -> Result<(), Error> {
        while let Some(Tok::Redir(fd, op)) = self.peek().cloned() {
            self.i += 1;
            let target = match self.peek().cloned() {
                Some(Tok::Word(w, _)) => {
                    self.i += 1;
                    w
                }
                None => return Err(Error::Incomplete(format!("file after `{op}`"))),
                _ => return Err(Error::Syntax(format!("expected a file after `{op}`"))),
            };
            let (fd, kind) = match op {
                ">" => (fd.unwrap_or(1), RedirKind::Out),
                ">>" => (fd.unwrap_or(1), RedirKind::Append),
                "<" => (fd.unwrap_or(0), RedirKind::In),
                ">&" => (fd.unwrap_or(1), RedirKind::Dup),
                "&>" => (1, RedirKind::OutErr),
                "&>>" => (1, RedirKind::AppendErr),
                _ => (0, RedirKind::HereStr),
            };
            out.push(Redir { fd, kind, target });
        }
        Ok(())
    }

    fn command(&mut self) -> Result<Cmd, Error> {
        match self.peek().cloned() {
            None => Err(Error::Incomplete("command".into())),
            Some(Tok::Op("(")) => {
                self.i += 1;
                let l = self.list(&[])?;
                if !self.is_op(")") {
                    return Err(if self.peek().is_none() { Error::Incomplete("missing )".into()) } else { Error::Syntax("expected )".into()) });
                }
                self.i += 1;
                let mut r = vec![];
                self.redirs(&mut r)?;
                Ok(Cmd::Sub(l, r))
            }
            Some(Tok::Op(o)) => Err(Error::Syntax(format!("unexpected `{}`", if o == "\n" { "newline" } else { o }))),
            Some(Tok::Word(w, _)) => match w.plain() {
                Some("{") => {
                    self.i += 1;
                    let l = self.list(&["}"])?;
                    self.expect_kw("}")?;
                    let mut r = vec![];
                    self.redirs(&mut r)?;
                    Ok(Cmd::Group(l, r))
                }
                Some("if") => {
                    self.i += 1;
                    let mut arms = vec![];
                    let mut otherwise = None;
                    loop {
                        let cond = self.list(&["then"])?;
                        self.expect_kw("then")?;
                        let body = self.list(&["elif", "else", "fi"])?;
                        arms.push((cond, body));
                        self.skip_newlines();
                        if self.is_kw("elif") {
                            self.i += 1;
                            continue;
                        }
                        if self.is_kw("else") {
                            self.i += 1;
                            otherwise = Some(self.list(&["fi"])?);
                        }
                        self.expect_kw("fi")?;
                        break;
                    }
                    let mut r = vec![];
                    self.redirs(&mut r)?;
                    Ok(Cmd::If { arms, otherwise, redirs: r })
                }
                Some("for") => {
                    self.i += 1;
                    let var = match self.peek().cloned() {
                        Some(Tok::Word(w, _)) if w.plain().is_some_and(is_name) => {
                            self.i += 1;
                            w.plain().unwrap().to_string()
                        }
                        None => return Err(Error::Incomplete("for NAME".into())),
                        _ => return Err(Error::Syntax("for: expected a variable name".into())),
                    };
                    self.skip_nl_only();
                    let mut words = None;
                    if self.is_kw("in") {
                        self.i += 1;
                        let mut ws = vec![];
                        while let Some(Tok::Word(w, _)) = self.peek().cloned() {
                            if w.plain() == Some("do") {
                                break;
                            }
                            ws.push(w);
                            self.i += 1;
                        }
                        words = Some(ws);
                    }
                    self.expect_kw("do")?;
                    let body = self.list(&["done"])?;
                    self.expect_kw("done")?;
                    let mut r = vec![];
                    self.redirs(&mut r)?;
                    Ok(Cmd::For { var, words, body, redirs: r })
                }
                Some(kw @ ("while" | "until")) => {
                    let until = kw == "until";
                    self.i += 1;
                    let cond = self.list(&["do"])?;
                    self.expect_kw("do")?;
                    let body = self.list(&["done"])?;
                    self.expect_kw("done")?;
                    let mut r = vec![];
                    self.redirs(&mut r)?;
                    Ok(Cmd::While { cond, body, until, redirs: r })
                }
                Some(kw) if RESERVED.contains(&kw) && kw != "!" && kw != "{" => Err(Error::Syntax(format!("unexpected `{kw}`"))),
                _ => {
                    // function definition: name ( ) body
                    if let (Some(name), Some(Tok::Op("(")), Some(Tok::Op(")"))) =
                        (w.plain().filter(|n| is_name(n) || n.contains('-')), self.toks.get(self.i + 1).map(|t| &t.tok), self.toks.get(self.i + 2).map(|t| &t.tok))
                    {
                        let name = name.to_string();
                        self.i += 3;
                        self.skip_nl_only();
                        let body = self.command()?;
                        return Ok(Cmd::Func { name, body: Box::new(body) });
                    }
                    self.simple()
                }
            },
            Some(Tok::Redir(..)) => self.simple(),
        }
    }

    fn simple(&mut self) -> Result<Cmd, Error> {
        let mut s = Simple::default();
        loop {
            match self.peek().cloned() {
                Some(Tok::Word(w, raw)) => {
                    // NAME=value before the command
                    if s.words.is_empty() {
                        if let Some(eq) = raw.find('=') {
                            let name = &raw[..eq];
                            if is_name(name) {
                                if let Some(Part::Lit(first, false)) = w.0.first() {
                                    if first.starts_with(&format!("{name}=")) {
                                        let mut parts = w.0.clone();
                                        if let Part::Lit(f, q) = &parts[0] {
                                            let rest = f[eq + 1..].to_string();
                                            parts[0] = Part::Lit(rest, *q);
                                        }
                                        s.assigns.push((name.to_string(), Word(parts)));
                                        self.i += 1;
                                        continue;
                                    }
                                }
                            }
                        }
                    }
                    s.words.push(w);
                    self.i += 1;
                }
                Some(Tok::Redir(..)) => self.redirs(&mut s.redirs)?,
                _ => break,
            }
        }
        Ok(Cmd::Simple(s))
    }
}

/// Expand aliases: a command-position word that is an alias is replaced by
/// its value (re-lexed). `lookup` returns the alias value.
fn expand_aliases(src: &str, toks: Vec<Token>, lookup: &dyn Fn(&str) -> Option<String>, depth: usize) -> Result<(String, Vec<Token>), Error> {
    if depth > 8 {
        return Ok((src.to_string(), toks));
    }
    let mut out = String::new();
    let mut last = 0;
    let mut cmd_pos = true;
    let mut changed = false;
    for t in &toks {
        match &t.tok {
            Tok::Word(w, raw) => {
                if cmd_pos {
                    if let Some(v) = w.plain().and_then(lookup) {
                        out.push_str(&src[last..t.start]);
                        out.push_str(&v);
                        last = t.end;
                        changed = true;
                        // `alias x='y '` (trailing space) makes the next word a command too
                        cmd_pos = v.ends_with(' ');
                        continue;
                    }
                    // assignments and some keywords keep command position
                    let kw = w.plain().is_some_and(|p| ["if", "then", "elif", "else", "do", "while", "until", "!", "{", "time"].contains(&p));
                    cmd_pos = kw || (raw.contains('=') && is_name(&raw[..raw.find('=').unwrap()]));
                } else {
                    cmd_pos = false;
                }
            }
            Tok::Op(o) => cmd_pos = matches!(*o, "|" | "||" | "&&" | ";" | "&" | "\n" | "("),
            Tok::Redir(..) => {}
        }
    }
    if !changed {
        return Ok((src.to_string(), toks));
    }
    out.push_str(&src[last..]);
    let toks = tokenize(&out)?;
    // values can't expand themselves forever, but can contain other aliases
    let (s, t) = expand_aliases(&out, toks, lookup, depth + 1)?;
    Ok((s, t))
}

pub fn parse_with_aliases(src: &str, lookup: &dyn Fn(&str) -> Option<String>) -> Result<List, Error> {
    let toks = tokenize(src)?;
    let (src, toks) = expand_aliases(src, toks, lookup, 0)?;
    let mut p = Parser { src: &src, toks, i: 0 };
    let l = p.list(&[])?;
    if p.peek().is_some() {
        return Err(Error::Syntax(format!("unexpected `{}`", p.tok_text())));
    }
    Ok(l)
}

pub fn parse(src: &str) -> Result<List, Error> {
    parse_with_aliases(src, &|_| None)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn simple(l: &List) -> &Simple {
        match &l.items[0].0.first.cmds[0] {
            Cmd::Simple(s) => s,
            c => panic!("{c:?}"),
        }
    }

    #[test]
    fn words_and_quotes() {
        let l = parse(r#"echo 'a b' "c $HOME" d\ e"#).unwrap();
        let s = simple(&l);
        assert_eq!(s.words.len(), 4);
        assert_eq!(s.words[1], Word(vec![Part::Lit("a b".into(), true)]));
        assert_eq!(s.words[2].0[1], Part::Var { name: "HOME".into(), op: None, quoted: true });
        assert_eq!(s.words[3], Word(vec![Part::Lit("d".into(), false), Part::Lit(" ".into(), true), Part::Lit("e".into(), false)]));
    }

    #[test]
    fn operators() {
        let l = parse("a | b && c || d; e &").unwrap();
        assert_eq!(l.items.len(), 2);
        assert_eq!(l.items[0].0.first.cmds.len(), 2);
        assert_eq!(l.items[0].0.rest.len(), 2);
        assert!(l.items[1].1);
    }

    #[test]
    fn redirections() {
        let l = parse("cmd >out 2>&1 <in >>log &>all 2>err").unwrap();
        let s = simple(&l);
        let kinds: Vec<(i32, RedirKind)> = s.redirs.iter().map(|r| (r.fd, r.kind)).collect();
        assert_eq!(
            kinds,
            vec![(1, RedirKind::Out), (2, RedirKind::Dup), (0, RedirKind::In), (1, RedirKind::Append), (1, RedirKind::OutErr), (2, RedirKind::Out)]
        );
    }

    #[test]
    fn expansions() {
        let l = parse("echo $(ls -l) ${X:-def} $((1+2)) ~/a `pwd`").unwrap();
        let s = simple(&l);
        assert_eq!(s.words[1].0[0], Part::Cmd("ls -l".into(), false));
        assert_eq!(s.words[2].0[0], Part::Var { name: "X".into(), op: Some((":-".into(), "def".into())), quoted: false });
        assert_eq!(s.words[3].0[0], Part::Arith("1+2".into(), false));
        assert_eq!(s.words[4].0[0], Part::Tilde(String::new()));
        assert_eq!(s.words[5].0[0], Part::Cmd("pwd".into(), false));
    }

    #[test]
    fn assignments() {
        let l = parse("A=1 B=\"x y\" cmd C=3").unwrap();
        let s = simple(&l);
        assert_eq!(s.assigns.len(), 2);
        assert_eq!(s.words.len(), 2);
    }

    #[test]
    fn incomplete() {
        for src in ["echo 'abc", "echo \"x", "a |", "a &&", "if true; then", "for x in a b; do echo", "echo $(ls", "f() {"] {
            assert!(matches!(parse(src), Err(Error::Incomplete(_))), "{src}: {:?}", parse(src));
        }
        assert!(matches!(parse("echo )"), Err(Error::Syntax(_))));
        assert!(matches!(parse("| a"), Err(Error::Syntax(_))));
    }

    #[test]
    fn compound() {
        let l = parse("if a; then b; elif c; then d; else e; fi").unwrap();
        assert!(matches!(&l.items[0].0.first.cmds[0], Cmd::If { arms, otherwise: Some(_), .. } if arms.len() == 2));
        let l = parse("for i in 1 2 3; do echo $i; done").unwrap();
        assert!(matches!(&l.items[0].0.first.cmds[0], Cmd::For { var, words: Some(w), .. } if var == "i" && w.len() == 3));
        let l = parse("while true\ndo\n  break\ndone").unwrap();
        assert!(matches!(&l.items[0].0.first.cmds[0], Cmd::While { until: false, .. }));
        let l = parse("mkcd() { mkdir -p \"$1\" && cd \"$1\"; }").unwrap();
        assert!(matches!(&l.items[0].0.first.cmds[0], Cmd::Func { name, .. } if name == "mkcd"));
    }

    #[test]
    fn aliases() {
        let lk = |n: &str| match n {
            "ll" => Some("ls -l".to_string()),
            "g" => Some("git".to_string()),
            _ => None,
        };
        let l = parse_with_aliases("ll /tmp | g status", &lk).unwrap();
        let s = simple(&l);
        assert_eq!(s.words[0].plain(), Some("ls"));
        assert_eq!(s.words[1].plain(), Some("-l"));
        // only in command position
        let l = parse_with_aliases("echo ll", &lk).unwrap();
        assert_eq!(simple(&l).words[1].plain(), Some("ll"));
    }

    #[test]
    fn comments_and_newlines() {
        let l = parse("echo a # comment\necho b\n\n").unwrap();
        assert_eq!(l.items.len(), 2);
    }
}
