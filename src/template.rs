//! Restricted template engine (spec Sections 2.3 and 2.4).
//!
//! Supported syntax: `{{ expr }}`, `{% if/elif/else/endif %}`,
//! `{% include "alias" %}`, `{% verbatim %}`, the filters `join`, `default`,
//! `lower`, the operators `== != in 'not in' and or not`, strict (non-coercing)
//! comparisons, and the fixed whitespace rules.

use std::collections::HashMap;

use serde_json::Value;

use crate::error::{Result, SkillError};

fn err(code: &'static str, message: impl Into<String>) -> SkillError {
    SkillError::new(code, message)
}

// ------------------------------------------------------------------- values

#[derive(Clone, Debug)]
pub enum TVal {
    Undefined,
    V(Value),
}

fn truthy(value: &TVal) -> bool {
    match value {
        TVal::Undefined => false,
        TVal::V(v) => match v {
            Value::Null => false,
            Value::Bool(b) => *b,
            Value::Number(n) => n.as_f64().map(|f| f != 0.0).unwrap_or(true),
            Value::String(s) => !s.is_empty(),
            Value::Array(a) => !a.is_empty(),
            Value::Object(o) => !o.is_empty(),
        },
    }
}

fn json_kind(v: &Value) -> &'static str {
    match v {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

fn strict_eq(a: &TVal, b: &TVal) -> Result<bool> {
    match (a, b) {
        (TVal::Undefined, TVal::Undefined) => Ok(true),
        (TVal::Undefined, _) | (_, TVal::Undefined) => Ok(false),
        (TVal::V(x), TVal::V(y)) => {
            if x.is_boolean() != y.is_boolean() {
                return Err(err("E_TEMPLATE_TYPE", "cannot compare bool with non-bool"));
            }
            if x.is_number() && y.is_number() {
                return Ok(x.as_f64().unwrap_or(f64::NAN) == y.as_f64().unwrap_or(f64::NAN));
            }
            if x.is_string() && y.is_string() {
                return Ok(x.as_str() == y.as_str());
            }
            if x.is_boolean() && y.is_boolean() {
                return Ok(x.as_bool() == y.as_bool());
            }
            if x.is_array() && y.is_array() {
                return Ok(x.as_array() == y.as_array());
            }
            if x.is_object() && y.is_object() {
                return Ok(x.as_object() == y.as_object());
            }
            if x.is_null() && y.is_null() {
                return Ok(true);
            }
            Err(err(
                "E_TEMPLATE_TYPE",
                format!("cannot compare {} with {}", json_kind(x), json_kind(y)),
            ))
        }
    }
}

fn contains(container: &TVal, item: &TVal) -> Result<bool> {
    match container {
        TVal::V(Value::String(s)) => match item {
            TVal::V(Value::String(x)) => Ok(s.contains(x.as_str())),
            _ => Err(err(
                "E_TEMPLATE_TYPE",
                "string membership requires a string",
            )),
        },
        TVal::V(Value::Array(a)) => Ok(match item {
            TVal::V(v) => a.contains(v),
            TVal::Undefined => false,
        }),
        TVal::V(Value::Object(o)) => Ok(match item {
            TVal::V(Value::String(k)) => o.contains_key(k),
            _ => false,
        }),
        _ => Err(err(
            "E_TEMPLATE_TYPE",
            "'in' requires a string, array, or object",
        )),
    }
}

fn scalar(value: &TVal) -> Result<String> {
    match value {
        TVal::Undefined => Err(err(
            "E_TEMPLATE_NULL_INTERP",
            "cannot interpolate an undefined value",
        )),
        TVal::V(Value::Null) => Err(err(
            "E_TEMPLATE_NULL_INTERP",
            "cannot interpolate a null value",
        )),
        TVal::V(Value::Bool(b)) => Ok(b.to_string()),
        TVal::V(Value::Number(n)) => {
            if let Some(i) = n.as_i64() {
                Ok(i.to_string())
            } else {
                let f = n.as_f64().unwrap_or(0.0);
                if f.fract() == 0.0 {
                    Ok(format!("{}", f as i64))
                } else {
                    Ok(format!("{f}"))
                }
            }
        }
        TVal::V(Value::String(s)) => Ok(s.clone()),
        TVal::V(other) => Err(err(
            "E_TEMPLATE_NONSCALAR_INTERP",
            format!("cannot interpolate {}; apply a filter", json_kind(other)),
        )),
    }
}

// ------------------------------------------------------------------ expression

#[derive(Clone, Debug)]
enum ETok {
    Str(String),
    Num(f64, bool),
    Name(String),
    Op(char),
    OpEq,
    OpNe,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum CmpOp {
    Eq,
    Ne,
    In,
    NotIn,
}

#[derive(Clone, Debug)]
enum Expr {
    Lit(Value),
    Path(Vec<String>),
    Not(Box<Expr>),
    And(Box<Expr>, Box<Expr>),
    Or(Box<Expr>, Box<Expr>),
    Cmp(CmpOp, Box<Expr>, Box<Expr>),
    Filter(String, Vec<Expr>, Box<Expr>),
}

fn tokenize_expr(src: &str) -> Result<Vec<ETok>> {
    let chars: Vec<char> = src.chars().collect();
    let mut toks = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        match c {
            '"' | '\'' => {
                let quote = c;
                i += 1;
                let mut s = String::new();
                let mut closed = false;
                while i < chars.len() {
                    let ch = chars[i];
                    if ch == '\\' && i + 1 < chars.len() {
                        let esc = chars[i + 1];
                        s.push(match esc {
                            'n' => '\n',
                            't' => '\t',
                            'r' => '\r',
                            other => other,
                        });
                        i += 2;
                    } else if ch == quote {
                        closed = true;
                        i += 1;
                        break;
                    } else {
                        s.push(ch);
                        i += 1;
                    }
                }
                if !closed {
                    return Err(err("E_TEMPLATE_SYNTAX", "unterminated string literal"));
                }
                toks.push(ETok::Str(s));
            }
            '0'..='9' => {
                let start = i;
                while i < chars.len() && (chars[i].is_ascii_digit() || chars[i] == '.') {
                    i += 1;
                }
                let text: String = chars[start..i].iter().collect();
                let value: f64 = text
                    .parse()
                    .map_err(|_| err("E_TEMPLATE_SYNTAX", format!("bad number {text}")))?;
                toks.push(ETok::Num(value, !text.contains('.')));
            }
            c if c.is_alphabetic() || c == '_' => {
                let start = i;
                while i < chars.len() && (chars[i].is_alphanumeric() || chars[i] == '_') {
                    i += 1;
                }
                toks.push(ETok::Name(chars[start..i].iter().collect()));
            }
            '=' | '!' => {
                if i + 1 < chars.len() && chars[i + 1] == '=' {
                    toks.push(if c == '=' { ETok::OpEq } else { ETok::OpNe });
                    i += 2;
                } else {
                    return Err(err("E_TEMPLATE_SYNTAX", format!("unexpected {c}")));
                }
            }
            '|' | '(' | ')' | ',' | '.' => {
                toks.push(ETok::Op(c));
                i += 1;
            }
            other => {
                return Err(err(
                    "E_TEMPLATE_SYNTAX",
                    format!("unexpected character {other:?}"),
                ))
            }
        }
    }
    Ok(toks)
}

struct EParser {
    toks: Vec<ETok>,
    i: usize,
    src: String,
}

impl EParser {
    fn peek(&self) -> Option<ETok> {
        self.toks.get(self.i).cloned()
    }

    fn fail(&self, msg: &str) -> SkillError {
        err(
            "E_TEMPLATE_SYNTAX",
            format!("{msg} in expression {:?}", self.src),
        )
    }

    fn expect_op(&mut self, c: char) -> Result<()> {
        match self.toks.get(self.i) {
            Some(ETok::Op(x)) if *x == c => {
                self.i += 1;
                Ok(())
            }
            _ => Err(self.fail(&format!("expected {c:?}"))),
        }
    }

    fn parse_or(&mut self) -> Result<Expr> {
        let mut node = self.parse_and()?;
        loop {
            let hit = matches!(self.peek(), Some(ETok::Name(n)) if n == "or");
            if !hit {
                break;
            }
            self.i += 1;
            node = Expr::Or(Box::new(node), Box::new(self.parse_and()?));
        }
        Ok(node)
    }

    fn parse_and(&mut self) -> Result<Expr> {
        let mut node = self.parse_not()?;
        loop {
            let hit = matches!(self.peek(), Some(ETok::Name(n)) if n == "and");
            if !hit {
                break;
            }
            self.i += 1;
            node = Expr::And(Box::new(node), Box::new(self.parse_not()?));
        }
        Ok(node)
    }

    fn parse_not(&mut self) -> Result<Expr> {
        let hit = matches!(self.peek(), Some(ETok::Name(n)) if n == "not");
        if hit {
            self.i += 1;
            return Ok(Expr::Not(Box::new(self.parse_not()?)));
        }
        self.parse_cmp()
    }

    fn parse_cmp(&mut self) -> Result<Expr> {
        let left = self.parse_filter()?;
        match self.peek() {
            Some(ETok::OpEq) => {
                self.i += 1;
                Ok(Expr::Cmp(
                    CmpOp::Eq,
                    Box::new(left),
                    Box::new(self.parse_filter()?),
                ))
            }
            Some(ETok::OpNe) => {
                self.i += 1;
                Ok(Expr::Cmp(
                    CmpOp::Ne,
                    Box::new(left),
                    Box::new(self.parse_filter()?),
                ))
            }
            Some(ETok::Name(n)) if n == "in" => {
                self.i += 1;
                Ok(Expr::Cmp(
                    CmpOp::In,
                    Box::new(left),
                    Box::new(self.parse_filter()?),
                ))
            }
            Some(ETok::Name(n)) if n == "not" => {
                self.i += 1;
                let is_in = matches!(self.peek(), Some(ETok::Name(m)) if m == "in");
                if !is_in {
                    return Err(self.fail("expected 'in' after 'not'"));
                }
                self.i += 1;
                Ok(Expr::Cmp(
                    CmpOp::NotIn,
                    Box::new(left),
                    Box::new(self.parse_filter()?),
                ))
            }
            _ => Ok(left),
        }
    }

    fn parse_filter(&mut self) -> Result<Expr> {
        let mut node = self.parse_primary()?;
        loop {
            let is_pipe = matches!(self.peek(), Some(ETok::Op('|')));
            if !is_pipe {
                break;
            }
            self.i += 1;
            let name = match self.peek() {
                Some(ETok::Name(n)) => {
                    self.i += 1;
                    n
                }
                _ => return Err(self.fail("expected filter name")),
            };
            let mut args = Vec::new();
            if matches!(self.peek(), Some(ETok::Op('('))) {
                self.i += 1;
                if !matches!(self.peek(), Some(ETok::Op(')'))) {
                    args.push(self.parse_or()?);
                    while matches!(self.peek(), Some(ETok::Op(','))) {
                        self.i += 1;
                        args.push(self.parse_or()?);
                    }
                }
                self.expect_op(')')?;
            }
            node = Expr::Filter(name, args, Box::new(node));
        }
        Ok(node)
    }

    fn parse_primary(&mut self) -> Result<Expr> {
        match self.peek() {
            Some(ETok::Str(s)) => {
                self.i += 1;
                Ok(Expr::Lit(Value::String(s)))
            }
            Some(ETok::Num(v, is_int)) => {
                self.i += 1;
                if is_int {
                    Ok(Expr::Lit(Value::from(v as i64)))
                } else {
                    serde_json::Number::from_f64(v)
                        .map(|n| Expr::Lit(Value::Number(n)))
                        .ok_or_else(|| self.fail("invalid number"))
                }
            }
            Some(ETok::Name(name)) => {
                self.i += 1;
                match name.as_str() {
                    "true" => return Ok(Expr::Lit(Value::Bool(true))),
                    "false" => return Ok(Expr::Lit(Value::Bool(false))),
                    "none" | "null" => return Ok(Expr::Lit(Value::Null)),
                    _ => {}
                }
                let mut names = vec![name];
                while matches!(self.peek(), Some(ETok::Op('.'))) {
                    self.i += 1;
                    match self.peek() {
                        Some(ETok::Name(next)) => {
                            self.i += 1;
                            names.push(next);
                        }
                        _ => return Err(self.fail("expected attribute name")),
                    }
                }
                Ok(Expr::Path(names))
            }
            Some(ETok::Op('(')) => {
                self.i += 1;
                let node = self.parse_or()?;
                self.expect_op(')')?;
                Ok(node)
            }
            other => Err(self.fail(&format!("unexpected token {other:?}"))),
        }
    }
}

fn parse_expr(src: &str) -> Result<Expr> {
    let toks = tokenize_expr(src)?;
    let mut parser = EParser {
        toks,
        i: 0,
        src: src.to_string(),
    };
    let node = parser.parse_or()?;
    if parser.i != parser.toks.len() {
        return Err(parser.fail("trailing tokens"));
    }
    Ok(node)
}

fn eval(node: &Expr, scope: &Value) -> Result<TVal> {
    match node {
        Expr::Lit(v) => Ok(TVal::V(v.clone())),
        Expr::Path(names) => {
            let mut cur = scope;
            for name in names {
                match cur.get(name) {
                    Some(next) => cur = next,
                    None => return Ok(TVal::Undefined),
                }
            }
            Ok(TVal::V(cur.clone()))
        }
        Expr::Not(inner) => Ok(TVal::V(Value::Bool(!truthy(&eval(inner, scope)?)))),
        Expr::And(a, b) => {
            let left = eval(a, scope)?;
            if !truthy(&left) {
                return Ok(TVal::V(Value::Bool(false)));
            }
            Ok(TVal::V(Value::Bool(truthy(&eval(b, scope)?))))
        }
        Expr::Or(a, b) => {
            let left = eval(a, scope)?;
            if truthy(&left) {
                return Ok(TVal::V(Value::Bool(true)));
            }
            Ok(TVal::V(Value::Bool(truthy(&eval(b, scope)?))))
        }
        Expr::Cmp(op, a, b) => {
            let left = eval(a, scope)?;
            let right = eval(b, scope)?;
            let result = match op {
                CmpOp::Eq => strict_eq(&left, &right)?,
                CmpOp::Ne => !strict_eq(&left, &right)?,
                CmpOp::In => contains(&right, &left)?,
                CmpOp::NotIn => !contains(&right, &left)?,
            };
            Ok(TVal::V(Value::Bool(result)))
        }
        Expr::Filter(name, args, operand) => {
            let value = eval(operand, scope)?;
            match name.as_str() {
                "default" => {
                    if args.len() != 1 {
                        return Err(err("E_TEMPLATE_SYNTAX", "default() takes one argument"));
                    }
                    match &value {
                        TVal::Undefined => eval(&args[0], scope),
                        TVal::V(Value::Null) => eval(&args[0], scope),
                        _ => Ok(value),
                    }
                }
                "join" => {
                    if args.len() != 1 {
                        return Err(err("E_TEMPLATE_SYNTAX", "join() takes one argument"));
                    }
                    let sep = match eval(&args[0], scope)? {
                        TVal::V(Value::String(s)) => s,
                        _ => return Err(err("E_TEMPLATE_TYPE", "join separator must be a string")),
                    };
                    match &value {
                        TVal::V(Value::Array(items)) => {
                            let mut parts = Vec::with_capacity(items.len());
                            for item in items {
                                parts.push(scalar(&TVal::V(item.clone()))?);
                            }
                            Ok(TVal::V(Value::String(parts.join(&sep))))
                        }
                        _ => Err(err("E_TEMPLATE_TYPE", "join() requires an array")),
                    }
                }
                "lower" => {
                    if !args.is_empty() {
                        return Err(err("E_TEMPLATE_SYNTAX", "lower takes no arguments"));
                    }
                    match &value {
                        TVal::V(Value::String(s)) => Ok(TVal::V(Value::String(s.to_lowercase()))),
                        _ => Err(err("E_TEMPLATE_TYPE", "lower requires a string")),
                    }
                }
                other => Err(err(
                    "E_TEMPLATE_FILTER_UNKNOWN",
                    format!("unknown filter {other:?}"),
                )),
            }
        }
    }
}

// ----------------------------------------------------------------------- scan

#[derive(Clone, Debug)]
enum Tok {
    Text(String),
    Expr {
        src: String,
        trim_l: bool,
        trim_r: bool,
    },
    Block {
        src: String,
        trim_l: bool,
        trim_r: bool,
    },
}

fn split_trims(raw: &str) -> (bool, bool, &str) {
    let trim_l = raw.starts_with('-');
    let trim_r = raw.len() > 1 && raw.ends_with('-');
    let mut inner = raw;
    if trim_l {
        inner = &inner[1..];
    }
    if trim_r {
        inner = &inner[..inner.len() - 1];
    }
    (trim_l, trim_r, inner.trim())
}

fn scan(source: &str) -> Result<Vec<Tok>> {
    let bytes = source.as_bytes();
    let mut toks = Vec::new();
    let mut i = 0;
    let mut text_start = 0;
    while i + 1 < bytes.len() {
        if bytes[i] != b'{' {
            i += 1;
            continue;
        }
        let is_expr = bytes.get(i + 1) == Some(&b'{');
        let is_block = bytes.get(i + 1) == Some(&b'%');
        if !is_expr && !is_block {
            i += 1;
            continue;
        }
        let close = if is_expr { "}}" } else { "%}" };
        let Some(end_rel) = source[i + 2..].find(close) else {
            return Err(err("E_TEMPLATE_SYNTAX", "unterminated template tag"));
        };
        let end = i + 2 + end_rel;
        if i > text_start {
            toks.push(Tok::Text(source[text_start..i].to_string()));
        }
        let (trim_l, trim_r, inner) = split_trims(&source[i + 2..end]);
        if is_expr {
            toks.push(Tok::Expr {
                src: inner.to_string(),
                trim_l,
                trim_r,
            });
            i = end + 2;
            text_start = i;
            continue;
        }
        let name = inner.split_whitespace().next().unwrap_or("");
        if name == "verbatim" {
            let mut j = end + 2;
            let mut found = None;
            while let Some(rel) = source[j..].find("{%") {
                let tag_start = j + rel;
                let Some(tag_end_rel) = source[tag_start + 2..].find("%}") else {
                    break;
                };
                let tag_end = tag_start + 2 + tag_end_rel;
                let content = source[tag_start + 2..tag_end]
                    .trim()
                    .trim_matches('-')
                    .trim();
                if content.split_whitespace().next() == Some("endverbatim") {
                    found = Some((tag_start, tag_end));
                    break;
                }
                j = tag_end + 2;
            }
            let (tag_start, tag_end) =
                found.ok_or_else(|| err("E_TEMPLATE_SYNTAX", "unterminated verbatim block"))?;
            toks.push(Tok::Text(source[end + 2..tag_start].to_string()));
            i = tag_end + 2;
            text_start = i;
            continue;
        }
        toks.push(Tok::Block {
            src: inner.to_string(),
            trim_l,
            trim_r,
        });
        i = end + 2;
        text_start = i;
    }
    if text_start < source.len() {
        toks.push(Tok::Text(source[text_start..].to_string()));
    }
    Ok(toks)
}

fn last_line_is_blank(s: &str) -> bool {
    let start = s.rfind('\n').map(|i| i + 1).unwrap_or(0);
    s[start..].chars().all(|c| c == ' ' || c == '\t')
}

fn strip_blank_line(s: &str) -> Option<&str> {
    for (i, c) in s.char_indices() {
        match c {
            ' ' | '\t' => continue,
            '\n' => return Some(&s[i + 1..]),
            _ => return None,
        }
    }
    None
}

fn trim_tokens(toks: &mut [Tok]) {
    for idx in 0..toks.len() {
        let (trim_l, trim_r) = match &toks[idx] {
            Tok::Expr { trim_l, trim_r, .. } | Tok::Block { trim_l, trim_r, .. } => {
                (*trim_l, *trim_r)
            }
            Tok::Text(_) => (false, false),
        };
        if trim_l && idx > 0 {
            if let Tok::Text(t) = &mut toks[idx - 1] {
                *t = t.trim_end().to_string();
            }
        }
        if trim_r && idx + 1 < toks.len() {
            if let Tok::Text(t) = &mut toks[idx + 1] {
                *t = t.trim_start().to_string();
            }
        }
    }

    for idx in 0..toks.len() {
        if !matches!(toks[idx], Tok::Block { .. }) {
            continue;
        }
        let prev = if idx > 0 {
            match &toks[idx - 1] {
                Tok::Text(t) => Some(t.clone()),
                _ => None,
            }
        } else {
            None
        };
        let next = if idx + 1 < toks.len() {
            match &toks[idx + 1] {
                Tok::Text(t) => Some(t.clone()),
                _ => None,
            }
        } else {
            None
        };
        let at_line_start = prev.as_deref().map(last_line_is_blank).unwrap_or(true);
        if !at_line_start {
            continue;
        }
        match &next {
            None => {
                if let (Some(p), true) = (&prev, idx > 0) {
                    toks[idx - 1] = Tok::Text(trim_spaces_tabs(p));
                }
            }
            Some(n) => {
                if let Some(rest) = strip_blank_line(n) {
                    if let (Some(p), true) = (&prev, idx > 0) {
                        toks[idx - 1] = Tok::Text(trim_spaces_tabs(p));
                    }
                    toks[idx + 1] = Tok::Text(rest.to_string());
                }
            }
        }
    }
}

fn trim_spaces_tabs(s: &str) -> String {
    s.trim_end_matches([' ', '\t']).to_string()
}

// ---------------------------------------------------------------------- parse

#[derive(Clone, Debug)]
enum Node {
    Text(String),
    Expr(Expr),
    If(Vec<(Option<Expr>, Vec<Node>)>),
    Include(String),
}

struct TParser {
    toks: Vec<Tok>,
    i: usize,
}

fn parse_include(src: &str) -> Result<String> {
    let rest = src.trim_start_matches("include").trim();
    let bytes = rest.as_bytes();
    if bytes.len() >= 2
        && (bytes[0] == b'"' || bytes[0] == b'\'')
        && bytes[bytes.len() - 1] == bytes[0]
    {
        Ok(rest[1..rest.len() - 1].to_string())
    } else {
        Err(err("E_TEMPLATE_SYNTAX", format!("bad include tag {src:?}")))
    }
}

impl TParser {
    fn parse(&mut self) -> Result<Vec<Node>> {
        self.parse_until(&[])
    }

    fn parse_until(&mut self, stops: &[&str]) -> Result<Vec<Node>> {
        let mut nodes = Vec::new();
        while self.i < self.toks.len() {
            match self.toks[self.i].clone() {
                Tok::Text(t) => {
                    nodes.push(Node::Text(t));
                    self.i += 1;
                }
                Tok::Expr { src, .. } => {
                    nodes.push(Node::Expr(parse_expr(&src)?));
                    self.i += 1;
                }
                Tok::Block { src, .. } => {
                    let name = src.split_whitespace().next().unwrap_or("");
                    if stops.contains(&name) {
                        return Ok(nodes);
                    }
                    match name {
                        "if" => nodes.push(self.parse_if()?),
                        "include" => {
                            nodes.push(Node::Include(parse_include(&src)?));
                            self.i += 1;
                        }
                        other => {
                            return Err(err(
                                "E_TEMPLATE_SYNTAX",
                                format!("unexpected block {other:?}"),
                            ))
                        }
                    }
                }
            }
        }
        Ok(nodes)
    }

    fn parse_if(&mut self) -> Result<Node> {
        let src = match self.toks[self.i].clone() {
            Tok::Block { src, .. } => src,
            _ => unreachable!(),
        };
        self.i += 1;
        let cond_src = src.trim_start_matches("if").trim();
        let mut branches = Vec::new();
        let mut cond = Some(parse_expr(cond_src)?);
        let mut seen_else = false;
        loop {
            let body = self.parse_until(&["elif", "else", "endif"])?;
            branches.push((cond.take(), body));
            let Some(Tok::Block { src, .. }) = self.toks.get(self.i).cloned() else {
                return Err(err("E_TEMPLATE_SYNTAX", "unterminated if block"));
            };
            let name = src.split_whitespace().next().unwrap_or("");
            match name {
                "elif" => {
                    if seen_else {
                        return Err(err("E_TEMPLATE_SYNTAX", "'elif' after 'else'"));
                    }
                    cond = Some(parse_expr(src.trim_start_matches("elif").trim())?);
                    self.i += 1;
                }
                "else" => {
                    if seen_else {
                        return Err(err("E_TEMPLATE_SYNTAX", "'else' after 'else'"));
                    }
                    seen_else = true;
                    cond = None;
                    self.i += 1;
                }
                "endif" => {
                    self.i += 1;
                    return Ok(Node::If(branches));
                }
                other => {
                    return Err(err(
                        "E_TEMPLATE_SYNTAX",
                        format!("unexpected block {other:?} inside if"),
                    ))
                }
            }
        }
    }
}

// --------------------------------------------------------------------- render

fn render_nodes(
    nodes: &[Node],
    scope: &Value,
    includes: &HashMap<String, String>,
    out: &mut String,
) -> Result<()> {
    for node in nodes {
        match node {
            Node::Text(t) => out.push_str(t),
            Node::Expr(expr) => out.push_str(&scalar(&eval(expr, scope)?)?),
            Node::If(branches) => {
                for (cond, body) in branches {
                    let matched = match cond {
                        None => true,
                        Some(c) => truthy(&eval(c, scope)?),
                    };
                    if matched {
                        render_nodes(body, scope, includes, out)?;
                        break;
                    }
                }
            }
            Node::Include(alias) => match includes.get(alias) {
                Some(content) => out.push_str(content),
                None => {
                    return Err(err(
                        "E_TEMPLATE_INCLUDE_UNKNOWN",
                        format!("include of undeclared or lazy alias {alias:?}"),
                    ))
                }
            },
        }
    }
    Ok(())
}

/// Render a template against a scope (`params` + `ctx`) with precompiled includes.
pub fn render_template(
    source: &str,
    scope: &Value,
    includes: &HashMap<String, String>,
) -> Result<String> {
    let mut toks = scan(source)?;
    trim_tokens(&mut toks);
    let nodes = TParser { toks, i: 0 }.parse()?;
    let mut out = String::new();
    render_nodes(&nodes, scope, includes, &mut out)?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn render(src: &str, scope: Value) -> String {
        render_template(src, &scope, &HashMap::new()).unwrap()
    }

    #[test]
    fn interpolation() {
        assert_eq!(
            render("Hi {{ params.name }}", json!({"params": {"name": "Ada"}})),
            "Hi Ada"
        );
        assert_eq!(render("{{ 1.0 }}", json!({})), "1");
        assert_eq!(render("{{ true }}", json!({})), "true");
    }

    #[test]
    fn truthiness() {
        let scope = json!({"params": {"s": "0", "e": "", "z": 0}});
        assert_eq!(
            render("{% if params.s %}yes{% endif %}", scope.clone()),
            "yes"
        );
        assert_eq!(
            render("{% if params.e %}yes{% else %}no{% endif %}", scope.clone()),
            "no"
        );
        assert_eq!(
            render("{% if params.z %}yes{% else %}no{% endif %}", scope),
            "no"
        );
    }

    #[test]
    fn filters() {
        let scope = json!({"params": {"xs": ["a", "b"], "maybe": null}});
        assert_eq!(
            render("{{ params.xs | join(\", \") }}", scope.clone()),
            "a, b"
        );
        assert_eq!(
            render("{{ params.maybe | default(\"x\") }}", scope.clone()),
            "x"
        );
        assert_eq!(render("{{ \"ABC\" | lower }}", scope), "abc");
    }

    #[test]
    fn strict_compare() {
        let scope = json!({"params": {"a": 1}});
        let result = render_template(
            "{% if params.a == \"x\" %}{% endif %}",
            &scope,
            &HashMap::new(),
        );
        assert!(result.is_err());
    }

    #[test]
    fn block_line_trimming() {
        assert_eq!(
            render(
                "a\n{% if params.x %}\nb\n{% endif %}\nc",
                json!({"params": {"x": true}})
            ),
            "a\nb\nc"
        );
    }

    #[test]
    fn verbatim() {
        assert_eq!(
            render("{% verbatim %}{{ not a tag }}{% endverbatim %}", json!({})),
            "{{ not a tag }}"
        );
    }

    #[test]
    fn include_and_cycle_free() {
        let mut includes = HashMap::new();
        includes.insert("owasp".to_string(), "OWASP".to_string());
        let out = render_template(
            "before {% include \"owasp\" %} after",
            &json!({}),
            &includes,
        )
        .unwrap();
        assert_eq!(out, "before OWASP after");
    }
}
