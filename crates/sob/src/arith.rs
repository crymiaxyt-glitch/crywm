//! $(( )) integer arithmetic: + - * / % ** << >> & | ^ ~ ! comparisons && || ?:

pub fn eval(src: &str, var: &dyn Fn(&str) -> Option<String>) -> Result<i64, String> {
    let toks = lex(src)?;
    let mut p = P { t: toks, i: 0, var };
    let v = p.ternary()?;
    if p.i < p.t.len() {
        return Err(format!("unexpected `{}`", p.t[p.i]));
    }
    Ok(v)
}

fn lex(s: &str) -> Result<Vec<String>, String> {
    let c: Vec<char> = s.chars().collect();
    let mut out = vec![];
    let mut i = 0;
    while i < c.len() {
        let ch = c[i];
        if ch.is_whitespace() {
            i += 1;
        } else if ch.is_ascii_alphanumeric() || ch == '_' {
            let st = i;
            while i < c.len() && (c[i].is_ascii_alphanumeric() || c[i] == '_') {
                i += 1;
            }
            out.push(c[st..i].iter().collect());
        } else {
            let two: String = c[i..(i + 2).min(c.len())].iter().collect();
            if ["**", "<<", ">>", "<=", ">=", "==", "!=", "&&", "||"].contains(&two.as_str()) {
                out.push(two);
                i += 2;
            } else if "+-*/%()<>&|^~!?:".contains(ch) {
                out.push(ch.to_string());
                i += 1;
            } else {
                return Err(format!("bad character `{ch}`"));
            }
        }
    }
    Ok(out)
}

struct P<'a> {
    t: Vec<String>,
    i: usize,
    var: &'a dyn Fn(&str) -> Option<String>,
}

impl P<'_> {
    fn peek(&self) -> Option<&str> {
        self.t.get(self.i).map(String::as_str)
    }
    fn eat(&mut self, s: &str) -> bool {
        if self.peek() == Some(s) {
            self.i += 1;
            true
        } else {
            false
        }
    }
    fn ternary(&mut self) -> Result<i64, String> {
        let c = self.binary(0)?;
        if self.eat("?") {
            let a = self.ternary()?;
            if !self.eat(":") {
                return Err("expected `:`".into());
            }
            let b = self.ternary()?;
            return Ok(if c != 0 { a } else { b });
        }
        Ok(c)
    }
    fn binary(&mut self, min: u8) -> Result<i64, String> {
        let mut l = self.unary()?;
        loop {
            let Some(op) = self.peek().map(String::from) else { break };
            let prec = match op.as_str() {
                "||" => 1,
                "&&" => 2,
                "|" => 3,
                "^" => 4,
                "&" => 5,
                "==" | "!=" => 6,
                "<" | ">" | "<=" | ">=" => 7,
                "<<" | ">>" => 8,
                "+" | "-" => 9,
                "*" | "/" | "%" => 10,
                "**" => 11,
                _ => break,
            };
            if prec < min {
                break;
            }
            self.i += 1;
            // ** is right-associative
            let r = self.binary(if op == "**" { prec } else { prec + 1 })?;
            l = match op.as_str() {
                "||" => ((l != 0) || (r != 0)) as i64,
                "&&" => ((l != 0) && (r != 0)) as i64,
                "|" => l | r,
                "^" => l ^ r,
                "&" => l & r,
                "==" => (l == r) as i64,
                "!=" => (l != r) as i64,
                "<" => (l < r) as i64,
                ">" => (l > r) as i64,
                "<=" => (l <= r) as i64,
                ">=" => (l >= r) as i64,
                "<<" => l.wrapping_shl(r as u32),
                ">>" => l.wrapping_shr(r as u32),
                "+" => l.wrapping_add(r),
                "-" => l.wrapping_sub(r),
                "*" => l.wrapping_mul(r),
                "/" | "%" if r == 0 => return Err("division by zero".into()),
                "/" => l.wrapping_div(r),
                "%" => l.wrapping_rem(r),
                _ => l.wrapping_pow(r.max(0) as u32),
            };
        }
        Ok(l)
    }
    fn unary(&mut self) -> Result<i64, String> {
        if self.eat("-") {
            return Ok(self.unary()?.wrapping_neg());
        }
        if self.eat("+") {
            return self.unary();
        }
        if self.eat("!") {
            return Ok((self.unary()? == 0) as i64);
        }
        if self.eat("~") {
            return Ok(!self.unary()?);
        }
        if self.eat("(") {
            let v = self.ternary()?;
            if !self.eat(")") {
                return Err("expected `)`".into());
            }
            return Ok(v);
        }
        let Some(t) = self.peek().map(String::from) else { return Err("expected a number".into()) };
        self.i += 1;
        if let Some(h) = t.strip_prefix("0x") {
            return i64::from_str_radix(h, 16).map_err(|e| e.to_string());
        }
        if t.chars().next().is_some_and(|c| c.is_ascii_digit()) {
            return t.parse().map_err(|_| format!("bad number `{t}`"));
        }
        // a variable name: its value (empty = 0)
        let v = (self.var)(&t).unwrap_or_default();
        let v = v.trim();
        if v.is_empty() {
            Ok(0)
        } else {
            v.parse().map_err(|_| format!("`{t}` is not a number"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::eval;
    #[test]
    fn math() {
        let v = |n: &str| (n == "x").then(|| "7".to_string());
        assert_eq!(eval("1 + 2 * 3", &v), Ok(7));
        assert_eq!(eval("(1 + 2) * 3", &v), Ok(9));
        assert_eq!(eval("2 ** 3 ** 2", &v), Ok(512));
        assert_eq!(eval("x * 2 - 1", &v), Ok(13));
        assert_eq!(eval("x > 5 && x < 10", &v), Ok(1));
        assert_eq!(eval("x % 4 == 3 ? 100 : 200", &v), Ok(100));
        assert_eq!(eval("-x + 0x10", &v), Ok(9));
        assert!(eval("1 / 0", &v).is_err());
    }
}
