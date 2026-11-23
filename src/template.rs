//! # `template` — the language of every text box
//!
//! Plain text, with:
//! - `@name`, `@name.field`, `@name.method(args)`, `@list[0]`: a value, as text.
//!   A name nothing knows stays as it is (`me@home.com`, `@someone`).
//! - `{@condition ? … : @condition ? … : …}`: if, else if, else (they nest; the
//!   whole conditional is inside the braces; `\:` and `\?` are literal there).
//!   A module (`@flow`, `@tools`, `@judge`…) is true while it is active.
//! - `@list.for_each(i, item){…}`: once per item (`@i` counts from 0).
//! - `@@`: an `@`; `\{` and `\}`: braces inside a block.
//! - A module (`@tts`, `@tools`, …: a map with a `guide`) on its own reads as its guide.
//!
//! Expressions (in `@( )`, arguments, `[ ]`): numbers, "text", `true`,
//! `false`, `null`, `[lists]`, names (with or without `@`), `+ - * / %`,
//! `== != < <= > >=`, `&& || !` (or `and or not`), and methods on every type
//! (see [`METHODS`]). Values are JSON; nothing here changes them.

use serde_json::{json, Map, Value};

/// The methods, by the type they work on, with what they do (for the editors).
pub const METHODS: &[(&str, &str, &str)] = &[
    ("any", "to_string()", "As text"),
    ("any", "to_json()", "As JSON text"),
    ("any", "type()", "text, number, boolean, list, map or null"),
    ("any", "is_null()", "Whether it has no value"),
    ("any", "is_empty()", "No value, empty text, list or map"),
    ("any", "or(fallback)", "Itself, or the fallback when it is empty"),
    ("text", "length()", "How many characters"),
    ("text", "to_number(fallback)", "As a number (the fallback if it isn't one)"),
    ("text", "to_int(fallback)", "As a whole number (the fallback if it isn't one)"),
    ("text", "upper()", "IN CAPITALS"),
    ("text", "lower()", "in small letters"),
    ("text", "capitalize()", "First letter capital"),
    ("text", "title()", "Each Word Capitalised"),
    ("text", "strip()", "Without spaces around it"),
    ("text", "lstrip()", "Without spaces before it"),
    ("text", "rstrip()", "Without spaces after it"),
    ("text", "split(separator)", "A list of its parts (by spaces if no separator)"),
    ("text", "lines()", "A list of its lines"),
    ("text", "replace(old, new)", "Every old replaced by new"),
    ("text", "contains(part)", "Whether it has part in it"),
    ("text", "starts_with(part)", "Whether it begins with part"),
    ("text", "ends_with(part)", "Whether it ends with part"),
    ("text", "index_of(part)", "Where part is (-1: not there)"),
    ("text", "count(part)", "How many times part is in it"),
    ("text", "slice(start, end)", "Characters start to end (negative: from the end)"),
    ("text", "repeat(times)", "Itself, times over"),
    ("text", "zfill(width)", "Padded with zeros in front"),
    ("text", "is_digit()", "Only digits"),
    ("text", "is_alpha()", "Only letters"),
    ("number", "to_string(decimals)", "As text, with that many decimals"),
    ("number", "round(decimals)", "Rounded"),
    ("number", "floor()", "Rounded down"),
    ("number", "ceil()", "Rounded up"),
    ("number", "abs()", "Without its sign"),
    ("number", "to_int()", "Its whole part"),
    ("number", "min(other)", "The smaller one"),
    ("number", "max(other)", "The larger one"),
    ("number", "clamp(low, high)", "Kept between low and high"),
    ("number", "pow(exponent)", "To the power"),
    ("list", "length()", "How many items"),
    ("list", "get(index, fallback)", "The item at index (negative: from the end)"),
    ("list", "first()", "The first item"),
    ("list", "last()", "The last item"),
    ("list", "append(item)", "With item added at the end"),
    ("list", "extend(list)", "With list's items added"),
    ("list", "insert(index, item)", "With item put at index"),
    ("list", "remove(item)", "Without the first such item"),
    ("list", "remove_at(index)", "Without the item at index"),
    ("list", "index_of(item)", "Where item is (-1: not there)"),
    ("list", "contains(item)", "Whether item is in it"),
    ("list", "count(item)", "How many times item is in it"),
    ("list", "join(separator)", "Its items as one text"),
    ("list", "slice(start, end)", "Items start to end"),
    ("list", "reverse()", "Backwards"),
    ("list", "sort()", "In order"),
    ("list", "unique()", "Without repeats"),
    ("list", "sum()", "Its numbers added up"),
    ("list", "min()", "The smallest item"),
    ("list", "max()", "The largest item"),
    ("list", "pluck(field)", "Each item's field"),
    ("list", "for_each(index, item){…}", "Writes the block once per item"),
    ("map", "length()", "How many keys"),
    ("map", "get(key, fallback)", "The value of key"),
    ("map", "keys()", "Its keys"),
    ("map", "values()", "Its values"),
    ("map", "items()", "Its [{key, value}]"),
    ("map", "has(key)", "Whether it has key"),
    ("map", "set(key, value)", "With key set to value"),
    ("map", "remove(key)", "Without key"),
    ("map", "merge(map)", "With map's keys added"),
    ("boolean", "to_string()", "true or false"),
];

/// Around a value a preview can't show yet (private-use characters).
pub const PLACEHOLDER: (char, char) = ('\u{E000}', '\u{E001}');

/// Fill `text`; `lookup` gives a name's value (`None`: not a name it knows).
pub fn render(text: &str, lookup: &dyn Fn(&str) -> Option<Value>) -> Result<String, String> {
    let nodes = parse(text)?;
    let mut out = String::new();
    write(&nodes, &Scope { lookup, locals: Vec::new(), preview: false }, &mut out, 0)?;
    Ok(out)
}

/// As [`render`], for showing what it fills to now: every `@name` reads as its
/// value; one not known yet (or empty) as itself between `PLACEHOLDER` marks,
/// for the page to show apart.
pub fn preview(text: &str, lookup: &dyn Fn(&str) -> Option<Value>) -> Result<String, String> {
    let nodes = parse(text)?;
    let mut out = String::new();
    write(&nodes, &Scope { lookup, locals: Vec::new(), preview: true }, &mut out, 0)?;
    Ok(out)
}

/// An expression's value (`@plans`, `@order.items.slice(0, 3)`…).
pub fn value(expr: &str, lookup: &dyn Fn(&str) -> Option<Value>) -> Result<Value, String> {
    eval(&expression(expr)?, &Scope { lookup, locals: Vec::new(), preview: false })
}

/// Whether `text` is well formed (names are not checked).
pub fn check(text: &str) -> Result<(), String> {
    parse(text).map(|_| ())
}

/// The names `text` reads (not a `for_each`'s own), in order, repeats kept.
pub fn names(text: &str) -> Vec<String> {
    let Ok(nodes) = parse(text) else {
        return text.split('@').skip(1).map(|t| t.chars().take_while(|c| is_name(*c)).collect::<String>()).filter(|n| !n.is_empty()).collect();
    };
    let mut out = Vec::new();
    names_in(&nodes, &mut Vec::new(), &mut out);
    out
}

fn names_in(nodes: &[Node], locals: &mut Vec<String>, out: &mut Vec<String>) {
    for n in nodes {
        match n {
            Node::Text(_) => {}
            Node::Value { expr, .. } => expr_names(expr, locals, out),
            Node::If { branches, otherwise } => {
                for (c, body) in branches {
                    expr_names(c, locals, out);
                    names_in(body, locals, out);
                }
                if let Some(body) = otherwise {
                    names_in(body, locals, out);
                }
            }
            Node::Each { list, index, item, body } => {
                expr_names(list, locals, out);
                locals.extend([index.clone(), item.clone()]);
                names_in(body, locals, out);
                locals.truncate(locals.len() - 2);
            }
        }
    }
}

fn expr_names(e: &Expr, locals: &[String], out: &mut Vec<String>) {
    match e {
        Expr::Name(n) if !locals.contains(n) => out.push(n.clone()),
        Expr::Lit(_) | Expr::Name(_) => {}
        Expr::List(items) => items.iter().for_each(|x| expr_names(x, locals, out)),
        Expr::Field(x, _) | Expr::Not(x) | Expr::Neg(x) => expr_names(x, locals, out),
        Expr::Index(a, b) | Expr::Bin(a, _, b) => {
            expr_names(a, locals, out);
            expr_names(b, locals, out);
        }
        Expr::Call(x, _, args) => {
            expr_names(x, locals, out);
            args.iter().for_each(|a| expr_names(a, locals, out));
        }
    }
}

/// A value as it reads in text: lists joined with commas, whole numbers without `.0`.
pub fn as_text(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Array(list) => list.iter().map(as_text).collect::<Vec<_>>().join(", "),
        Value::Number(n) => num_text(n.as_f64().unwrap_or_default()),
        Value::Object(m) if m.get("guide").is_some_and(Value::is_string) => as_text(&m["guide"]),
        other => other.to_string(),
    }
}

fn num_text(f: f64) -> String {
    if f.fract() == 0.0 && f.abs() < 1e15 {
        format!("{}", f as i64)
    } else {
        format!("{f}")
    }
}

// ── Parsing ─────────────────────────────────────────────────────────────────

#[derive(Debug, Clone)]
enum Node {
    Text(String),
    /// `raw`: as written, kept when the name is unknown.
    Value { expr: Expr, raw: String },
    If { branches: Vec<(Expr, Vec<Node>)>, otherwise: Option<Vec<Node>> },
    Each { list: Expr, index: String, item: String, body: Vec<Node> },
}

#[derive(Debug, Clone)]
enum Expr {
    Lit(Value),
    Name(String),
    List(Vec<Expr>),
    Field(Box<Expr>, String),
    Index(Box<Expr>, Box<Expr>),
    Call(Box<Expr>, String, Vec<Expr>),
    Not(Box<Expr>),
    Neg(Box<Expr>),
    Bin(Box<Expr>, &'static str, Box<Expr>),
}

fn parse(text: &str) -> Result<Vec<Node>, String> {
    let chars: Vec<char> = text.chars().collect();
    let mut at = 0;
    let nodes = nodes(&chars, &mut at, Stop::End)?;
    Ok(nodes)
}

const fn is_name(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

#[derive(Clone, Copy, PartialEq)]
enum Stop {
    /// The end of the text.
    End,
    /// An unescaped `}`.
    Brace,
    /// An unescaped `}` or `:` (a branch of `{@cond ? … : …}`).
    Branch,
}

/// Text and blocks until `stop`.
fn nodes(c: &[char], at: &mut usize, stop: Stop) -> Result<Vec<Node>, String> {
    let mut out = Vec::new();
    let mut text = String::new();
    let flush = |text: &mut String, out: &mut Vec<Node>| {
        if !text.is_empty() {
            out.push(Node::Text(std::mem::take(text)));
        }
    };
    while *at < c.len() {
        let ch = c[*at];
        if ch == '\\' && matches!(c.get(*at + 1), Some('{') | Some('}') | Some(':') | Some('?')) {
            text.push(c[*at + 1]);
            *at += 2;
        } else if ch == '{' && question_mark(c, *at + 1).is_some() {
            flush(&mut text, &mut out);
            out.push(brace_conditional(c, at)?);
        } else if stop != Stop::End && ch == '{' {
            // Braces in a block must pair (JSON, say): kept as text.
            *at += 1;
            let body = nodes(c, at, Stop::Brace)?;
            expect(c, at, '}', "a { has no closing }")?;
            flush(&mut text, &mut out);
            out.push(Node::Text("{".into()));
            out.extend(body);
            out.push(Node::Text("}".into()));
        } else if stop != Stop::End && ch == '}' || stop == Stop::Branch && ch == ':' {
            break;
        } else if ch == '@' && c.get(*at + 1) == Some(&'@') {
            text.push('@');
            *at += 2;
        } else if ch == '@' && c.get(*at + 1) == Some(&'(') && !after_word(c, *at) {
            flush(&mut text, &mut out);
            *at += 1;
            out.push(conditional(c, at)?);
        } else if ch == '@' && c.get(*at + 1).is_some_and(|n| n.is_ascii_alphabetic() || *n == '_') && !after_word(c, *at) {
            flush(&mut text, &mut out);
            out.push(reference(c, at)?);
        } else {
            text.push(ch);
            *at += 1;
        }
    }
    flush(&mut text, &mut out);
    Ok(out)
}

/// Where the `?` of a condition starting at `from` is: `@…?` before any brace or `:`.
fn question_mark(c: &[char], from: usize) -> Option<usize> {
    let mut i = from;
    while c.get(i).is_some_and(|x| *x == ' ') {
        i += 1;
    }
    if c.get(i) != Some(&'@') || c.get(i + 1) == Some(&'@') {
        return None;
    }
    let (mut depth, mut quote) = (0i32, None::<char>);
    while i < c.len() {
        let ch = c[i];
        match quote {
            Some(_) if ch == '\\' => i += 1,
            Some(q) if ch == q => quote = None,
            Some(_) => {}
            None if ch == '"' || ch == '\'' => quote = Some(ch),
            None if ch == '(' || ch == '[' => depth += 1,
            None if ch == ')' || ch == ']' => depth -= 1,
            None if depth == 0 && ch == '?' => return Some(i),
            None if matches!(ch, '{' | '}' | ':' | '\n') => return None,
            None => {}
        }
        i += 1;
    }
    None
}

/// `{@cond ? … : @cond ? … : …}`.
fn brace_conditional(c: &[char], at: &mut usize) -> Result<Node, String> {
    let start = *at;
    let (mut branches, mut otherwise) = (Vec::new(), None);
    let mut from = *at + 1;
    loop {
        let q = question_mark(c, from).ok_or_else(|| format!("a condition needs a ? (at character {})", from + 1))?;
        let cond = expression(&c[from..q].iter().collect::<String>())?;
        *at = q + 1;
        branches.push((cond, trimmed(nodes(c, at, Stop::Branch)?)));
        match c.get(*at) {
            Some(':') => {
                *at += 1;
                if let Some(_) = question_mark(c, *at) {
                    from = *at;
                    continue;
                }
                otherwise = Some(trimmed(nodes(c, at, Stop::Brace)?));
                expect(c, at, '}', "a { has no closing }")?;
                break;
            }
            Some('}') => {
                *at += 1;
                break;
            }
            _ => return Err(format!("a {{ has no closing }} (at character {})", start + 1)),
        }
    }
    Ok(Node::If { branches, otherwise })
}

/// Without the spaces at either end (`{@x ? yes : no}`).
fn trimmed(mut body: Vec<Node>) -> Vec<Node> {
    if let Some(Node::Text(t)) = body.first_mut() {
        *t = t.trim_start_matches(' ').to_string();
    }
    if let Some(Node::Text(t)) = body.last_mut() {
        *t = t.trim_end_matches(' ').to_string();
    }
    body
}

fn after_word(c: &[char], at: usize) -> bool {
    at > 0 && is_name(c[at - 1])
}

fn expect(c: &[char], at: &mut usize, want: char, why: &str) -> Result<(), String> {
    if c.get(*at) == Some(&want) {
        *at += 1;
        Ok(())
    } else {
        Err(format!("{why} (at character {})", *at + 1))
    }
}

fn skip_space(c: &[char], at: &mut usize) {
    while c.get(*at).is_some_and(|x| x.is_whitespace()) {
        *at += 1;
    }
}

/// `(cond)?{…}` then any `:(cond){…}`, then maybe `:{…}`.
fn conditional(c: &[char], at: &mut usize) -> Result<Node, String> {
    let mut branches = Vec::new();
    let mut otherwise = None;
    let cond = paren_expr(c, at)?;
    skip_space(c, at);
    expect(c, at, '?', "a condition `@( )` must be followed by ?{")?;
    skip_space(c, at);
    branches.push((cond, block(c, at)?));
    loop {
        let mut look = *at;
        skip_space(c, &mut look);
        if c.get(look) != Some(&':') {
            break;
        }
        look += 1;
        skip_space(c, &mut look);
        match c.get(look) {
            Some('(') => {
                *at = look;
                let cond = paren_expr(c, at)?;
                skip_space(c, at);
                branches.push((cond, block(c, at)?));
            }
            Some('{') => {
                *at = look;
                otherwise = Some(block(c, at)?);
                break;
            }
            _ => break,
        }
    }
    Ok(Node::If { branches, otherwise })
}

/// `{ … }`.
fn block(c: &[char], at: &mut usize) -> Result<Vec<Node>, String> {
    expect(c, at, '{', "a block must start with {")?;
    let body = nodes(c, at, Stop::Brace)?;
    expect(c, at, '}', "a block has no closing }")?;
    Ok(body)
}

/// `( expression )`, the parentheses matched outside quotes.
fn paren_expr(c: &[char], at: &mut usize) -> Result<Expr, String> {
    let start = *at;
    skip_parens(c, at)?;
    let inside: String = c[start + 1..*at - 1].iter().collect();
    expression(&inside)
}

/// Past `( … )`, matched outside quotes.
fn skip_parens(c: &[char], at: &mut usize) -> Result<(), String> {
    let start = *at;
    expect(c, at, '(', "( expected")?;
    let (mut depth, mut quote) = (1, None::<char>);
    while *at < c.len() && depth > 0 {
        let ch = c[*at];
        match quote {
            Some(_) if ch == '\\' => *at += 1,
            Some(q) if ch == q => quote = None,
            Some(_) => {}
            None if ch == '"' || ch == '\'' => quote = Some(ch),
            None if ch == '(' => depth += 1,
            None if ch == ')' => depth -= 1,
            None => {}
        }
        *at += 1;
    }
    if depth > 0 {
        return Err(format!("a ( has no closing ) (at character {})", start + 1));
    }
    Ok(())
}

/// `@name.field.method(args)[i]…` (and a `.for_each(i, v){…}` block).
fn reference(c: &[char], at: &mut usize) -> Result<Node, String> {
    let start = *at;
    *at += 1;
    let name = |at: &mut usize| {
        let s = *at;
        while c.get(*at).is_some_and(|x| is_name(*x)) {
            *at += 1;
        }
        c[s..*at].iter().collect::<String>()
    };
    let mut expr = Expr::Name(name(at));
    loop {
        match c.get(*at) {
            // A `.` ends a sentence unless a name follows it.
            Some('.') if c.get(*at + 1).is_some_and(|x| x.is_ascii_alphabetic() || *x == '_') => {
                *at += 1;
                let field = name(at);
                if c.get(*at) == Some(&'(') {
                    let args_start = *at;
                    skip_parens(c, at)?;
                    let inside: String = c[args_start + 1..*at - 1].iter().collect();
                    if field == "for_each" {
                        let names: Vec<String> = c[args_start + 1..*at - 1].iter().collect::<String>().split(',').map(|s| s.trim().trim_start_matches('@').to_string()).collect();
                        let (index, item) = match names.as_slice() {
                            [i, v] if !i.is_empty() && !v.is_empty() => (i.clone(), v.clone()),
                            [v] if !v.is_empty() => ("index".to_string(), v.clone()),
                            _ => return Err("for_each takes the names it gives: for_each(index, item)".into()),
                        };
                        skip_space(c, at);
                        let body = block(c, at)?;
                        return Ok(Node::Each { list: expr, index, item, body });
                    }
                    expr = Expr::Call(Box::new(expr), field, arguments(&inside)?);
                } else {
                    expr = Expr::Field(Box::new(expr), field);
                }
            }
            Some('[') => {
                let s = *at;
                let mut depth = 0;
                while *at < c.len() {
                    if c[*at] == '[' {
                        depth += 1;
                    } else if c[*at] == ']' {
                        depth -= 1;
                        if depth == 0 {
                            break;
                        }
                    }
                    *at += 1;
                }
                expect(c, at, ']', "a [ has no closing ]")?;
                let inside: String = c[s + 1..*at - 1].iter().collect();
                expr = Expr::Index(Box::new(expr), Box::new(expression(&inside)?));
            }
            _ => break,
        }
    }
    Ok(Node::Value { expr, raw: c[start..*at].iter().collect() })
}


// ── Expressions ─────────────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Num(f64),
    Str(String),
    Name(String),
    Op(&'static str),
}

const OPS: [&str; 22] = ["&&", "||", "==", "!=", ">=", "<=", ">", "<", "!", "+", "-", "*", "/", "%", "(", ")", "[", "]", ",", ".", "?", ":"];

fn lex(text: &str) -> Result<Vec<Tok>, String> {
    let c: Vec<char> = text.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < c.len() {
        let ch = c[i];
        if ch.is_whitespace() {
            i += 1;
        } else if ch == '"' || ch == '\'' {
            let mut s = String::new();
            i += 1;
            loop {
                match c.get(i) {
                    None => return Err("text in quotes has no closing quote".into()),
                    Some('\\') => {
                        s.push(match c.get(i + 1) {
                            Some('n') => '\n',
                            Some(x) => *x,
                            None => '\\',
                        });
                        i += 2;
                    }
                    Some(q) if *q == ch => {
                        i += 1;
                        break;
                    }
                    Some(x) => {
                        s.push(*x);
                        i += 1;
                    }
                }
            }
            out.push(Tok::Str(s));
        } else if ch.is_ascii_digit() {
            let s = i;
            while c.get(i).is_some_and(|x| x.is_ascii_digit() || (*x == '.' && c.get(i + 1).is_some_and(|y| y.is_ascii_digit()))) {
                i += 1;
            }
            let t: String = c[s..i].iter().collect();
            out.push(Tok::Num(t.parse().map_err(|_| format!("{t} is not a number"))?));
        } else if ch == '@' || ch.is_ascii_alphabetic() || ch == '_' {
            let s = if ch == '@' { i + 1 } else { i };
            i = s;
            while c.get(i).is_some_and(|x| is_name(*x)) {
                i += 1;
            }
            let word: String = c[s..i].iter().collect();
            if word.is_empty() {
                return Err("a name is needed after @".into());
            }
            out.push(match word.as_str() {
                "and" => Tok::Op("&&"),
                "or" => Tok::Op("||"),
                "not" => Tok::Op("!"),
                _ => Tok::Name(word),
            });
        } else if let Some(op) = OPS.iter().find(|op| c[i..].iter().take(op.len()).copied().eq(op.chars())) {
            out.push(Tok::Op(op));
            i += op.len();
        } else {
            return Err(format!("`{ch}` isn't allowed here"));
        }
    }
    Ok(out)
}

fn expression(text: &str) -> Result<Expr, String> {
    let toks = lex(text)?;
    if toks.is_empty() {
        return Err("an empty ( )".into());
    }
    let mut p = Parser { toks, at: 0 };
    let e = p.or()?;
    match p.toks.get(p.at) {
        None => Ok(e),
        Some(t) => Err(format!("unexpected {} in `{text}`", show(t))),
    }
}

/// A method's arguments: `a, b` (none when empty).
fn arguments(text: &str) -> Result<Vec<Expr>, String> {
    let toks = lex(text)?;
    let mut p = Parser { toks, at: 0 };
    let mut out = Vec::new();
    while p.at < p.toks.len() {
        out.push(p.or()?);
        if p.at < p.toks.len() && !p.eat(",") {
            return Err(format!("`,` expected between arguments in ({text})"));
        }
    }
    Ok(out)
}

fn show(t: &Tok) -> String {
    match t {
        Tok::Num(n) => num_text(*n),
        Tok::Str(s) => format!("\"{s}\""),
        Tok::Name(n) => n.clone(),
        Tok::Op(o) => format!("`{o}`"),
    }
}

struct Parser {
    toks: Vec<Tok>,
    at: usize,
}

impl Parser {
    fn eat(&mut self, op: &str) -> bool {
        if self.toks.get(self.at) == Some(&Tok::Op(match OPS.iter().find(|o| **o == op) {
            Some(o) => o,
            None => return false,
        })) {
            self.at += 1;
            true
        } else {
            false
        }
    }

    fn or(&mut self) -> Result<Expr, String> {
        let mut l = self.and()?;
        while self.eat("||") {
            l = Expr::Bin(Box::new(l), "||", Box::new(self.and()?));
        }
        Ok(l)
    }

    fn and(&mut self) -> Result<Expr, String> {
        let mut l = self.not()?;
        while self.eat("&&") {
            l = Expr::Bin(Box::new(l), "&&", Box::new(self.not()?));
        }
        Ok(l)
    }

    fn not(&mut self) -> Result<Expr, String> {
        if self.eat("!") {
            return Ok(Expr::Not(Box::new(self.not()?)));
        }
        self.compare()
    }

    fn compare(&mut self) -> Result<Expr, String> {
        let l = self.sum()?;
        for op in ["==", "!=", ">=", "<=", ">", "<"] {
            if self.eat(op) {
                let op = OPS.iter().find(|o| **o == op).expect("an op");
                return Ok(Expr::Bin(Box::new(l), op, Box::new(self.sum()?)));
            }
        }
        Ok(l)
    }

    fn sum(&mut self) -> Result<Expr, String> {
        let mut l = self.product()?;
        loop {
            let op = if self.eat("+") { "+" } else if self.eat("-") { "-" } else { return Ok(l) };
            l = Expr::Bin(Box::new(l), op, Box::new(self.product()?));
        }
    }

    fn product(&mut self) -> Result<Expr, String> {
        let mut l = self.unary()?;
        loop {
            let op = if self.eat("*") {
                "*"
            } else if self.eat("/") {
                "/"
            } else if self.eat("%") {
                "%"
            } else {
                return Ok(l);
            };
            l = Expr::Bin(Box::new(l), op, Box::new(self.unary()?));
        }
    }

    fn unary(&mut self) -> Result<Expr, String> {
        if self.eat("-") {
            return Ok(Expr::Neg(Box::new(self.unary()?)));
        }
        self.postfix()
    }

    fn postfix(&mut self) -> Result<Expr, String> {
        let mut e = self.primary()?;
        loop {
            if self.eat(".") {
                let Some(Tok::Name(name)) = self.toks.get(self.at).cloned() else { return Err("a name is needed after `.`".into()) };
                self.at += 1;
                if self.eat("(") {
                    let mut args = Vec::new();
                    if !self.eat(")") {
                        loop {
                            args.push(self.or()?);
                            if self.eat(")") {
                                break;
                            }
                            if !self.eat(",") {
                                return Err(format!("`,` or `)` expected in {name}( )"));
                            }
                        }
                    }
                    e = Expr::Call(Box::new(e), name, args);
                } else {
                    e = Expr::Field(Box::new(e), name);
                }
            } else if self.eat("[") {
                let i = self.or()?;
                if !self.eat("]") {
                    return Err("a [ has no closing ]".into());
                }
                e = Expr::Index(Box::new(e), Box::new(i));
            } else {
                return Ok(e);
            }
        }
    }

    fn primary(&mut self) -> Result<Expr, String> {
        let t = self.toks.get(self.at).cloned().ok_or("the expression ends too soon")?;
        self.at += 1;
        Ok(match t {
            Tok::Num(n) => Expr::Lit(json!(n)),
            Tok::Str(s) => Expr::Lit(Value::String(s)),
            Tok::Name(n) => match n.as_str() {
                "true" => Expr::Lit(Value::Bool(true)),
                "false" => Expr::Lit(Value::Bool(false)),
                "null" | "none" => Expr::Lit(Value::Null),
                _ => Expr::Name(n),
            },
            Tok::Op("(") => {
                let e = self.or()?;
                if !self.eat(")") {
                    return Err("a ( has no closing )".into());
                }
                e
            }
            Tok::Op("[") => {
                let mut items = Vec::new();
                if !self.eat("]") {
                    loop {
                        items.push(self.or()?);
                        if self.eat("]") {
                            break;
                        }
                        if !self.eat(",") {
                            return Err("`,` or `]` expected in a list".into());
                        }
                    }
                }
                Expr::List(items)
            }
            t => return Err(format!("unexpected {}", show(&t))),
        })
    }
}

// ── Evaluation ──────────────────────────────────────────────────────────────

struct Scope<'a> {
    lookup: &'a dyn Fn(&str) -> Option<Value>,
    locals: Vec<(String, Value)>,
    /// Unknown names are values too (`null`), and nothing reads as empty.
    preview: bool,
}

impl Scope<'_> {
    fn get(&self, name: &str) -> Option<Value> {
        self.locals.iter().rev().find(|(n, _)| n == name).map(|(_, v)| v.clone()).or_else(|| (self.lookup)(name))
    }
}

/// The deepest nesting written (a loop inside a loop inside …).
const MAX_DEPTH: usize = 16;
/// The most text one fill writes.
const MAX_OUT: usize = 1 << 20;

fn write(nodes: &[Node], scope: &Scope<'_>, out: &mut String, depth: usize) -> Result<(), String> {
    if depth > MAX_DEPTH {
        return Err("blocks nest too deep".into());
    }
    for n in nodes {
        if out.len() > MAX_OUT {
            return Err("the text grew too long".into());
        }
        match n {
            Node::Text(t) => out.push_str(t),
            Node::Value { expr, raw } => {
                if scope.preview {
                    let text = if root_known(expr, scope) { as_text(&eval(expr, scope)?) } else { String::new() };
                    if text.trim().is_empty() {
                        out.push_str(&format!("{}{raw}{}", PLACEHOLDER.0, PLACEHOLDER.1));
                    } else {
                        out.push_str(&text);
                    }
                } else if !root_known(expr, scope) {
                    out.push_str(raw);
                } else {
                    out.push_str(&as_text(&eval(expr, scope)?));
                }
            }
            Node::If { branches, otherwise } => {
                let chosen = branches.iter().map(|(c, b)| eval(c, scope).map(|v| (truthy(&v), b))).collect::<Result<Vec<_>, _>>()?;
                if let Some((_, body)) = chosen.into_iter().find(|(yes, _)| *yes) {
                    write(body, scope, out, depth + 1)?;
                } else if let Some(body) = otherwise {
                    write(body, scope, out, depth + 1)?;
                }
            }
            Node::Each { list, index, item, body } => {
                let items: Vec<(Value, Value)> = match eval(list, scope)? {
                    Value::Array(a) => a.into_iter().enumerate().map(|(i, v)| (json!(i), v)).collect(),
                    Value::Object(m) => m.into_iter().map(|(k, v)| (Value::String(k), v)).collect(),
                    Value::Null => Vec::new(),
                    other => return Err(format!("for_each needs a list, not {}", type_name(&other))),
                };
                for (i, v) in items {
                    let mut inner = Scope { lookup: scope.lookup, locals: scope.locals.clone(), preview: scope.preview };
                    inner.locals.push((index.clone(), i));
                    inner.locals.push((item.clone(), v));
                    write(body, &inner, out, depth + 1)?;
                }
            }
        }
    }
    Ok(())
}

fn root_known(e: &Expr, scope: &Scope<'_>) -> bool {
    match e {
        Expr::Name(n) => scope.get(n).is_some(),
        Expr::Field(e, _) | Expr::Index(e, _) | Expr::Call(e, _, _) => root_known(e, scope),
        _ => true,
    }
}

fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().unwrap_or_default() != 0.0,
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(m) => m.get("active").map_or(!m.is_empty(), truthy),
    }
}

fn type_name(v: &Value) -> &'static str {
    match v {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "text",
        Value::Array(_) => "list",
        Value::Object(_) => "map",
    }
}

fn num(v: &Value) -> Option<f64> {
    v.as_f64()
}

fn eval(e: &Expr, scope: &Scope<'_>) -> Result<Value, String> {
    Ok(match e {
        Expr::Lit(v) => v.clone(),
        Expr::Name(n) => scope.get(n).unwrap_or(Value::Null),
        Expr::List(items) => Value::Array(items.iter().map(|x| eval(x, scope)).collect::<Result<_, _>>()?),
        Expr::Field(e, f) => field(&eval(e, scope)?, f),
        Expr::Index(e, i) => index(&eval(e, scope)?, &eval(i, scope)?),
        Expr::Call(e, m, args) => {
            let target = eval(e, scope)?;
            let args = args.iter().map(|a| eval(a, scope)).collect::<Result<Vec<_>, _>>()?;
            method(&target, m, &args)?
        }
        Expr::Not(e) => Value::Bool(!truthy(&eval(e, scope)?)),
        Expr::Neg(e) => json!(-num(&eval(e, scope)?).ok_or("only a number can be negative")?),
        Expr::Bin(l, op, r) => {
            if *op == "&&" {
                let a = eval(l, scope)?;
                return Ok(if truthy(&a) { Value::Bool(truthy(&eval(r, scope)?)) } else { Value::Bool(false) });
            }
            if *op == "||" {
                let a = eval(l, scope)?;
                return Ok(if truthy(&a) { Value::Bool(true) } else { Value::Bool(truthy(&eval(r, scope)?)) });
            }
            binary(&eval(l, scope)?, op, &eval(r, scope)?)?
        }
    })
}

fn field(v: &Value, f: &str) -> Value {
    match v {
        Value::Object(m) => m.get(f).cloned().unwrap_or(Value::Null),
        Value::Array(a) => f.parse::<usize>().ok().and_then(|i| a.get(i).cloned()).unwrap_or(Value::Null),
        _ => Value::Null,
    }
}

fn index(v: &Value, i: &Value) -> Value {
    match (v, i) {
        (Value::Array(a), Value::Number(n)) => at(a.len(), n.as_f64().unwrap_or_default() as i64).and_then(|i| a.get(i).cloned()).unwrap_or(Value::Null),
        (Value::Object(m), Value::String(k)) => m.get(k).cloned().unwrap_or(Value::Null),
        (Value::String(s), Value::Number(n)) => {
            let chars: Vec<char> = s.chars().collect();
            at(chars.len(), n.as_f64().unwrap_or_default() as i64).map(|i| Value::String(chars[i].to_string())).unwrap_or(Value::Null)
        }
        _ => Value::Null,
    }
}

/// A position from the start, or (negative) from the end.
fn at(len: usize, i: i64) -> Option<usize> {
    let i = if i < 0 { len as i64 + i } else { i };
    (0..len as i64).contains(&i).then_some(i as usize)
}

fn range(len: usize, start: Option<&Value>, end: Option<&Value>) -> (usize, usize) {
    let pos = |v: Option<&Value>, d: usize| match v.and_then(Value::as_f64) {
        Some(f) if f < 0.0 => (len as i64 + f as i64).max(0) as usize,
        Some(f) => (f as usize).min(len),
        None => d,
    };
    let (s, e) = (pos(start, 0), pos(end, len));
    (s, e.max(s))
}

fn binary(a: &Value, op: &str, b: &Value) -> Result<Value, String> {
    let both = num(a).zip(num(b));
    Ok(match op {
        "==" => Value::Bool(equal(a, b)),
        "!=" => Value::Bool(!equal(a, b)),
        ">" | "<" | ">=" | "<=" => {
            let ord = match (a, b) {
                (Value::String(x), Value::String(y)) => x.cmp(y),
                _ => match both {
                    Some((x, y)) => x.partial_cmp(&y).unwrap_or(std::cmp::Ordering::Equal),
                    None => return Ok(Value::Bool(false)), // null or unlike types: never ordered
                },
            };
            Value::Bool(match op {
                ">" => ord.is_gt(),
                "<" => ord.is_lt(),
                ">=" => ord.is_ge(),
                _ => ord.is_le(),
            })
        }
        "+" => match (a, b) {
            (Value::Array(x), Value::Array(y)) => Value::Array(x.iter().chain(y).cloned().collect()),
            (Value::String(_), _) | (_, Value::String(_)) => Value::String(format!("{}{}", as_text(a), as_text(b))),
            _ => json!(both.map(|(x, y)| x + y).ok_or_else(|| format!("can't add {} and {}", type_name(a), type_name(b)))?),
        },
        "-" | "*" | "/" | "%" => {
            if let ("*", Value::String(s), Value::Number(n)) | ("*", Value::Number(n), Value::String(s)) = (op, a, b) {
                return Ok(Value::String(s.repeat(n.as_f64().unwrap_or(0.0).clamp(0.0, 10_000.0) as usize)));
            }
            let (x, y) = both.ok_or_else(|| format!("`{op}` needs numbers, not {} and {}", type_name(a), type_name(b)))?;
            json!(match op {
                "-" => x - y,
                "*" => x * y,
                "/" if y == 0.0 => return Err("division by zero".into()),
                "/" => x / y,
                _ if y == 0.0 => return Err("division by zero".into()),
                _ => x % y,
            })
        }
        _ => return Err(format!("no operator {op}")),
    })
}

fn equal(a: &Value, b: &Value) -> bool {
    match (num(a), num(b)) {
        (Some(x), Some(y)) => x == y,
        _ => a == b,
    }
}

fn arg<'a>(args: &'a [Value], i: usize) -> Option<&'a Value> {
    args.get(i)
}

fn text_arg(args: &[Value], i: usize, default: &str) -> String {
    args.get(i).map(as_text).unwrap_or_else(|| default.to_string())
}

fn sorted(mut items: Vec<Value>) -> Vec<Value> {
    items.sort_by(|a, b| match (num(a), num(b)) {
        (Some(x), Some(y)) => x.partial_cmp(&y).unwrap_or(std::cmp::Ordering::Equal),
        _ => as_text(a).cmp(&as_text(b)),
    });
    items
}

fn method(v: &Value, m: &str, args: &[Value]) -> Result<Value, String> {
    // Any type.
    match m {
        "to_string" | "str" if !v.is_number() => return Ok(Value::String(as_text(v))),
        "to_json" => return Ok(Value::String(v.to_string())),
        "type" => return Ok(Value::String(type_name(v).into())),
        "is_null" => return Ok(Value::Bool(v.is_null())),
        "is_empty" => return Ok(Value::Bool(!truthy(v) && !matches!(v, Value::Bool(false) | Value::Number(_)))),
        "or" | "default" => return Ok(if truthy(v) || matches!(v, Value::Bool(false) | Value::Number(_)) { v.clone() } else { args.first().cloned().unwrap_or(Value::Null) }),
        _ => {}
    }
    let bad = || Err(format!("{} has no method {m}()", match type_name(v) { "text" => "text".to_string(), t => format!("a {t}") }));
    Ok(match v {
        Value::String(s) => {
            let chars: Vec<char> = s.chars().collect();
            match m {
                "length" | "len" => json!(chars.len()),
                "to_number" | "to_float" => s.trim().parse::<f64>().map(|f| json!(f)).unwrap_or_else(|_| args.first().cloned().unwrap_or(Value::Null)),
                "to_int" => s.trim().parse::<f64>().map(|f| json!(f.trunc() as i64)).unwrap_or_else(|_| args.first().cloned().unwrap_or(Value::Null)),
                "upper" => Value::String(s.to_uppercase()),
                "lower" => Value::String(s.to_lowercase()),
                "capitalize" => Value::String(chars.first().map(|c| c.to_uppercase().collect::<String>() + &chars[1..].iter().collect::<String>().to_lowercase()).unwrap_or_default()),
                "title" => Value::String(s.split(' ').map(|w| { let mut c = w.chars(); c.next().map(|f| f.to_uppercase().collect::<String>() + &c.as_str().to_lowercase()).unwrap_or_default() }).collect::<Vec<_>>().join(" ")),
                "strip" | "trim" => Value::String(s.trim().into()),
                "lstrip" => Value::String(s.trim_start().into()),
                "rstrip" => Value::String(s.trim_end().into()),
                "split" => Value::Array(match arg(args, 0) {
                    Some(sep) if !as_text(sep).is_empty() => s.split(as_text(sep).as_str()).map(|p| Value::String(p.into())).collect(),
                    _ => s.split_whitespace().map(|p| Value::String(p.into())).collect(),
                }),
                "lines" => Value::Array(s.lines().map(|p| Value::String(p.into())).collect()),
                "replace" => Value::String(s.replace(&text_arg(args, 0, ""), &text_arg(args, 1, ""))),
                "contains" => Value::Bool(s.contains(&text_arg(args, 0, ""))),
                "starts_with" => Value::Bool(s.starts_with(&text_arg(args, 0, ""))),
                "ends_with" => Value::Bool(s.ends_with(&text_arg(args, 0, ""))),
                "index_of" | "find" => json!(s.find(&text_arg(args, 0, "")).map_or(-1, |b| s[..b].chars().count() as i64)),
                "count" => json!(if text_arg(args, 0, "").is_empty() { 0 } else { s.matches(&text_arg(args, 0, "")).count() }),
                "slice" => {
                    let (a, b) = range(chars.len(), arg(args, 0), arg(args, 1));
                    Value::String(chars[a..b].iter().collect())
                }
                "repeat" => Value::String(s.repeat(arg(args, 0).and_then(Value::as_f64).unwrap_or(1.0).clamp(0.0, 10_000.0) as usize)),
                "zfill" => Value::String(format!("{:0>w$}", s, w = arg(args, 0).and_then(Value::as_f64).unwrap_or(0.0).clamp(0.0, 1000.0) as usize)),
                "is_digit" => Value::Bool(!s.is_empty() && s.chars().all(|c| c.is_ascii_digit())),
                "is_alpha" => Value::Bool(!s.is_empty() && s.chars().all(char::is_alphabetic)),
                _ => return bad(),
            }
        }
        Value::Number(n) => {
            let f = n.as_f64().unwrap_or_default();
            let other = |i| arg(args, i).and_then(Value::as_f64);
            match m {
                "to_string" | "str" | "to_fixed" => Value::String(match other(0) { Some(d) => format!("{f:.*}", d.clamp(0.0, 20.0) as usize), None => num_text(f) }),
                "round" => { let p = 10f64.powi(other(0).unwrap_or(0.0).clamp(0.0, 15.0) as i32); json!((f * p).round() / p) }
                "floor" => json!(f.floor()),
                "ceil" => json!(f.ceil()),
                "abs" => json!(f.abs()),
                "to_int" => json!(f.trunc() as i64),
                "min" => json!(f.min(other(0).unwrap_or(f))),
                "max" => json!(f.max(other(0).unwrap_or(f))),
                "clamp" => json!(f.max(other(0).unwrap_or(f)).min(other(1).unwrap_or(f))),
                "pow" => json!(f.powf(other(0).unwrap_or(1.0))),
                "is_int" => Value::Bool(f.fract() == 0.0),
                _ => return bad(),
            }
        }
        Value::Array(a) => {
            let i_arg = |i| arg(args, i).and_then(Value::as_f64).map(|f| f as i64);
            match m {
                "length" | "len" => json!(a.len()),
                "get" => i_arg(0).and_then(|i| at(a.len(), i)).and_then(|i| a.get(i).cloned()).or_else(|| args.get(1).cloned()).unwrap_or(Value::Null),
                "first" => a.first().cloned().unwrap_or(Value::Null),
                "last" => a.last().cloned().unwrap_or(Value::Null),
                "append" | "add" | "push" => Value::Array(a.iter().cloned().chain(args.first().cloned()).collect()),
                "extend" => Value::Array(a.iter().cloned().chain(args.first().and_then(Value::as_array).into_iter().flatten().cloned()).collect()),
                "insert" => {
                    let mut out = a.clone();
                    let i = i_arg(0).map(|i| if i < 0 { (a.len() as i64 + i).max(0) as usize } else { (i as usize).min(a.len()) }).unwrap_or(a.len());
                    out.insert(i, args.get(1).cloned().unwrap_or(Value::Null));
                    Value::Array(out)
                }
                "remove" => {
                    let mut out = a.clone();
                    if let Some(p) = args.first().and_then(|x| out.iter().position(|y| equal(x, y))) {
                        out.remove(p);
                    }
                    Value::Array(out)
                }
                "remove_at" | "pop" => {
                    let mut out = a.clone();
                    if let Some(i) = at(a.len(), i_arg(0).unwrap_or(-1)) {
                        out.remove(i);
                    }
                    Value::Array(out)
                }
                "index_of" => json!(args.first().and_then(|x| a.iter().position(|y| equal(x, y))).map_or(-1, |p| p as i64)),
                "contains" => Value::Bool(args.first().is_some_and(|x| a.iter().any(|y| equal(x, y)))),
                "count" => json!(args.first().map_or(0, |x| a.iter().filter(|y| equal(x, y)).count())),
                "join" => Value::String(a.iter().map(as_text).collect::<Vec<_>>().join(&text_arg(args, 0, ", "))),
                "slice" => {
                    let (s, e) = range(a.len(), arg(args, 0), arg(args, 1));
                    Value::Array(a[s..e].to_vec())
                }
                "reverse" => Value::Array(a.iter().rev().cloned().collect()),
                "sort" => Value::Array(sorted(a.clone())),
                "unique" => {
                    let mut out: Vec<Value> = Vec::new();
                    for x in a {
                        if !out.iter().any(|y| equal(x, y)) {
                            out.push(x.clone());
                        }
                    }
                    Value::Array(out)
                }
                "sum" => json!(a.iter().filter_map(num).sum::<f64>()),
                "min" => sorted(a.clone()).first().cloned().unwrap_or(Value::Null),
                "max" => sorted(a.clone()).last().cloned().unwrap_or(Value::Null),
                "pluck" | "map" => Value::Array(a.iter().map(|x| field(x, &text_arg(args, 0, ""))).collect()),
                _ => return bad(),
            }
        }
        Value::Object(o) => {
            let key = text_arg(args, 0, "");
            match m {
                "length" | "len" => json!(o.len()),
                "get" => o.get(&key).cloned().or_else(|| args.get(1).cloned()).unwrap_or(Value::Null),
                "keys" => Value::Array(o.keys().map(|k| Value::String(k.clone())).collect()),
                "values" => Value::Array(o.values().cloned().collect()),
                "items" => Value::Array(o.iter().map(|(k, v)| json!({ "key": k, "value": v })).collect()),
                "has" | "contains" => Value::Bool(o.contains_key(&key)),
                "set" => {
                    let mut out = o.clone();
                    out.insert(key, args.get(1).cloned().unwrap_or(Value::Null));
                    Value::Object(out)
                }
                "remove" => {
                    let mut out = o.clone();
                    out.remove(&key);
                    Value::Object(out)
                }
                "merge" => {
                    let mut out: Map<String, Value> = o.clone();
                    if let Some(Value::Object(more)) = args.first() {
                        out.extend(more.clone());
                    }
                    Value::Object(out)
                }
                _ => return bad(),
            }
        }
        Value::Bool(b) => match m {
            "to_string" | "str" => Value::String(b.to_string()),
            _ => return bad(),
        },
        Value::Null => match m {
            // Nothing has no parts: a method on null is null (so `@missing.upper()` is empty).
            _ => Value::Null,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vars(name: &str) -> Option<Value> {
        let all = json!({
            "name": "ada lovelace", "plan": "pro", "seats": 12, "vip": true, "price": 9.5,
            "items": ["tea", "cake", "tea"], "home": { "city": "Pune", "zip": "411001" },
            "orders": [{ "id": 1, "total": 20 }, { "id": 2, "total": 35 }],
            "tts": { "model": "s2.1-pro", "guide": "GUIDE" },
        });
        all.get(name).cloned()
    }

    fn r(t: &str) -> String {
        render(t, &vars).unwrap_or_else(|e| format!("ERR {e}"))
    }

    #[test]
    fn values_fields_and_methods() {
        assert_eq!(r("Hi @name.title(), from @home.city."), "Hi Ada Lovelace, from Pune.");
        assert_eq!(r("@seats.to_string() seats, @price.round(0) each"), "12 seats, 10 each");
        assert_eq!(r("@items.unique().join(\" & \") (@items.length())"), "tea & cake (3)");
        assert_eq!(r("@items[0].upper() @items[-1]"), "TEA tea");
        assert_eq!(r("@orders.pluck(\"total\").sum()"), "55");
        assert_eq!(r("@home.zip.to_int(0) @name.to_number(-1)"), "411001 -1");
        assert_eq!(r("@home.keys()"), "city, zip");
        assert_eq!(r("@missing.upper() stays"), "@missing.upper() stays");
        assert_eq!(r("write to me@home.com"), "write to me@home.com");
        assert_eq!(r("costs @@5"), "costs @5");
    }

    #[test]
    fn conditions_branch() {
        let t = "@(plan == \"pro\" && seats > 10)?{big pro}:(plan == \"pro\"){pro}:{basic}";
        assert_eq!(r(t), "big pro");
        assert_eq!(r("@(@vip)?{VIP }:{}hello"), "VIP hello");
        assert_eq!(r("@(tts.model == \"drama-3\")?{drama}:(tts.model.starts_with(\"s2\")){fish @tts.guide}:{@tts.guide}"), "fish GUIDE");
        assert_eq!(r("@(!vip)?{no}: and then"), ": and then");
        assert_eq!(r("@(seats > 100)?{a}:{@(vip)?{nested vip}:{b}}"), "nested vip");
        assert_eq!(r("@(missing)?{x}:{none}"), "none");
    }

    #[test]
    fn conditions_inside_braces() {
        assert_eq!(r("{@vip?VIP} hello"), "VIP hello");
        assert_eq!(r("{@plan == \"pro\" ? big : small}"), "big");
        assert_eq!(r("{@seats > 100 ? huge : @seats > 10 ? mid : tiny}"), "mid");
        assert_eq!(r("{@missing ? x}rest"), "rest");
        assert_eq!(r("{@vip ? Note\\: a colon\\? yes}"), "Note: a colon? yes");
        assert_eq!(r("{@vip ? {@seats > 5 ? nested @name.upper()}}"), "nested ADA LOVELACE");
        assert_eq!(r("json {\"a\": 1} and {plain}"), "json {\"a\": 1} and {plain}");
        assert_eq!(render("{@judge?on}{@flow?flow}", &|n| match n { "judge" => Some(json!({ "active": false })), "flow" => Some(json!({ "active": true })), _ => None }).unwrap(), "flow", "a module is true while active");
        assert!(check("{@vip ? oops").is_err());
        assert_eq!(preview("@name.title() said @said, at @missing; {@vip?VIP}", &|n| match n { "said" => Some(json!("")), _ => vars(n) }).unwrap(), "Ada Lovelace said \u{E000}@said\u{E001}, at \u{E000}@missing\u{E001}; VIP", "a preview marks what it can't show yet");
    }

    #[test]
    fn loops_repeat() {
        assert_eq!(r("@orders.for_each(i, o){#@i: @o.total; }"), "#0: 20; #1: 35; ");
        assert_eq!(r("@items.for_each(t){[@t]}"), "[tea][cake][tea]");
        assert_eq!(r("@orders.for_each(i, o){@(o.total > 25)?{big @o.id}:{}}"), "big 2");
        assert_eq!(r("@home.for_each(k, v){@k=@v,}"), "city=Pune,zip=411001,");
    }

    #[test]
    fn braces_and_mistakes() {
        assert_eq!(r("@(vip)?{json {\"a\": 1}}"), "json {\"a\": 1}");
        assert_eq!(r("@(vip)?{a \\} b}"), "a } b");
        assert!(check("@(vip)?{oops").is_err());
        assert!(check("@(vip {x}").is_err());
        assert!(check("@(vip)").is_err());
        assert!(r("@(seats / 0 > 1)?{x}").starts_with("ERR"));
        assert!(r("@seats.upper()").starts_with("ERR"));
    }
}
