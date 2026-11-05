//! # `expr` — the two small languages of a flow's text boxes
//!
//! A **condition**: `@team_size >= 50 && (@plan == "pro" || @coupon != null)`.
//! A **calculation**: `(@price + @tax) * 2`. Only variables, operators and
//! parentheses, with the numbers and text to compare against: no arithmetic in a
//! condition, no comparing in a calculation, and types are checked before a call.

use serde_json::Value;

#[derive(Debug, Clone, PartialEq)]
pub enum Ty {
    Number,
    Text,
    Label(Vec<String>),
    List(Box<Ty>),
    Object,
}

#[derive(Debug, Clone, PartialEq)]
pub struct VarTy {
    pub ty: Ty,
    pub nullable: bool,
}

#[derive(Debug, Clone, PartialEq)]
enum Token {
    Num(f64),
    Str(String),
    Var(String),
    Null,
    Op(&'static str),
    Open,
    Close,
}

const OPS: [&str; 13] = ["&&", "||", "==", "!=", ">=", "<=", ">", "<", "!", "+", "-", "*", "/"];
const LOGIC: [&str; 3] = ["&&", "||", "!"];
const COMPARE: [&str; 6] = ["==", "!=", ">=", "<=", ">", "<"];
const ARITHMETIC: [&str; 4] = ["+", "-", "*", "/"];

fn tokens(text: &str) -> Result<Vec<Token>, String> {
    let mut out = Vec::new();
    let mut rest = text.trim_start();
    while let Some(c) = rest.chars().next() {
        let name_len = |s: &str| s.find(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '.')).unwrap_or(s.len());
        let used = if c == '@' {
            let name = rest[1..][..name_len(&rest[1..])].trim_end_matches('.');
            if name.is_empty() {
                return Err("a variable needs a name after @".into());
            }
            out.push(Token::Var(name.to_string()));
            1 + name.len()
        } else if c == '(' || c == ')' {
            out.push(if c == '(' { Token::Open } else { Token::Close });
            1
        } else if c == '"' || c == '\'' {
            let end = rest[1..].find(c).ok_or("this text has no closing quote")?;
            out.push(Token::Str(rest[1..1 + end].to_string()));
            end + 2
        } else if c.is_ascii_digit() {
            let len = rest.find(|c: char| !(c.is_ascii_digit() || c == '.')).unwrap_or(rest.len());
            out.push(Token::Num(rest[..len].parse().map_err(|_| format!("{} is not a number", &rest[..len]))?));
            len
        } else if let Some(op) = OPS.iter().find(|op| rest.starts_with(**op)) {
            out.push(Token::Op(op));
            op.len()
        } else if rest.starts_with("null") {
            out.push(Token::Null);
            4
        } else {
            let word: String = rest.chars().take_while(|c| !c.is_whitespace()).collect();
            return Err(format!("`{word}` isn't allowed: variables start with @, and text goes in quotes"));
        };
        rest = rest[used..].trim_start();
    }
    Ok(out)
}

/// Something to compare.
#[derive(Debug, Clone, PartialEq)]
pub enum Atom {
    Var(String),
    Num(f64),
    Str(String),
    Null,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Cond {
    Or(Box<Cond>, Box<Cond>),
    And(Box<Cond>, Box<Cond>),
    Not(Box<Cond>),
    Cmp(Atom, &'static str, Atom),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Calc {
    Num(f64),
    Var(String),
    Neg(Box<Calc>),
    Bin(Box<Calc>, char, Box<Calc>),
}

struct Parser {
    tokens: Vec<Token>,
    at: usize,
}

impl Parser {
    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.at)
    }

    fn eat_op(&mut self, ops: &[&'static str]) -> Option<&'static str> {
        match self.peek() {
            Some(Token::Op(op)) if ops.contains(op) => {
                let op = *op;
                self.at += 1;
                Some(op)
            }
            _ => None,
        }
    }

    fn close(&mut self) -> Result<(), String> {
        if self.peek() == Some(&Token::Close) {
            self.at += 1;
            return Ok(());
        }
        Err("a bracket is never closed".into())
    }

    fn or(&mut self) -> Result<Cond, String> {
        let mut left = self.and()?;
        while self.eat_op(&["||"]).is_some() {
            left = Cond::Or(Box::new(left), Box::new(self.and()?));
        }
        Ok(left)
    }

    fn and(&mut self) -> Result<Cond, String> {
        let mut left = self.not()?;
        while self.eat_op(&["&&"]).is_some() {
            left = Cond::And(Box::new(left), Box::new(self.not()?));
        }
        Ok(left)
    }

    fn not(&mut self) -> Result<Cond, String> {
        if self.eat_op(&["!"]).is_some() {
            return Ok(Cond::Not(Box::new(self.not()?)));
        }
        if self.peek() == Some(&Token::Open) {
            self.at += 1;
            let inside = self.or()?;
            self.close()?;
            return Ok(inside);
        }
        let left = self.atom()?;
        let Some(op) = self.eat_op(&COMPARE) else {
            return Err(match self.peek() {
                Some(Token::Op(op)) if ARITHMETIC.contains(op) => "no arithmetic in a condition: use a calculation for that".to_string(),
                _ => format!("{} must be compared with something", describe(&left)),
            });
        };
        Ok(Cond::Cmp(left, op, self.atom()?))
    }

    fn atom(&mut self) -> Result<Atom, String> {
        let token = self.peek().cloned();
        self.at += 1;
        match token {
            Some(Token::Var(name)) => Ok(Atom::Var(name)),
            Some(Token::Num(n)) => Ok(Atom::Num(n)),
            Some(Token::Str(s)) => Ok(Atom::Str(s)),
            Some(Token::Null) => Ok(Atom::Null),
            Some(Token::Op(op)) if ARITHMETIC.contains(&op) => Err("no arithmetic in a condition: use a calculation for that".into()),
            Some(Token::Op(op)) => Err(format!("`{op}` is missing what comes before it")),
            Some(_) => Err("expected a variable or a value here".into()),
            None => Err("it ends too early".into()),
        }
    }

    fn add(&mut self) -> Result<Calc, String> {
        let mut left = self.mul()?;
        while let Some(op) = self.eat_op(&["+", "-"]) {
            left = Calc::Bin(Box::new(left), op.chars().next().unwrap_or('+'), Box::new(self.mul()?));
        }
        Ok(left)
    }

    fn mul(&mut self) -> Result<Calc, String> {
        let mut left = self.unary()?;
        while let Some(op) = self.eat_op(&["*", "/"]) {
            left = Calc::Bin(Box::new(left), op.chars().next().unwrap_or('*'), Box::new(self.unary()?));
        }
        Ok(left)
    }

    fn unary(&mut self) -> Result<Calc, String> {
        if self.eat_op(&["-"]).is_some() {
            return Ok(Calc::Neg(Box::new(self.unary()?)));
        }
        let token = self.peek().cloned();
        self.at += 1;
        match token {
            Some(Token::Num(n)) => Ok(Calc::Num(n)),
            Some(Token::Var(name)) => Ok(Calc::Var(name)),
            Some(Token::Open) => {
                let inside = self.add()?;
                self.close()?;
                Ok(inside)
            }
            Some(Token::Op(op)) if LOGIC.contains(&op) || COMPARE.contains(&op) => Err("no comparing in a calculation: use a condition for that".into()),
            Some(Token::Str(_) | Token::Null) => Err("a calculation takes only numbers".into()),
            Some(_) => Err("expected a variable or a number here".into()),
            None => Err("it ends too early".into()),
        }
    }

    fn finish(&self) -> Result<(), String> {
        match self.peek() {
            None => Ok(()),
            Some(Token::Close) => Err("a closing bracket has no opening one".into()),
            Some(Token::Op(op)) if ARITHMETIC.contains(op) => Err("no arithmetic in a condition: use a calculation for that".into()),
            Some(Token::Op(op)) if LOGIC.contains(op) || COMPARE.contains(op) => Err("no comparing in a calculation: use a condition for that".into()),
            Some(_) => Err("an operator is missing between two values".into()),
        }
    }
}

fn describe(a: &Atom) -> String {
    match a {
        Atom::Var(name) => format!("@{name}"),
        Atom::Num(n) => n.to_string(),
        Atom::Str(s) => format!("\"{s}\""),
        Atom::Null => "null".into(),
    }
}

pub fn condition(text: &str) -> Result<Cond, String> {
    let mut p = Parser { tokens: tokens(text)?, at: 0 };
    let parsed = p.or()?;
    p.finish()?;
    Ok(parsed)
}

pub fn calculation(text: &str) -> Result<Calc, String> {
    let mut p = Parser { tokens: tokens(text)?, at: 0 };
    let parsed = p.add()?;
    p.finish()?;
    Ok(parsed)
}

type Lookup<'a> = &'a dyn Fn(&str) -> Option<VarTy>;
type Values<'a> = &'a dyn Fn(&str) -> Option<Value>;

fn number(v: &Value) -> Option<f64> {
    v.as_f64().or_else(|| v.as_str()?.trim().parse().ok())
}

impl Cond {
    /// Do its types fit?
    pub fn check(&self, types: Lookup<'_>) -> Result<(), String> {
        match self {
            Cond::Or(a, b) | Cond::And(a, b) => a.check(types).and_then(|()| b.check(types)),
            Cond::Not(a) => a.check(types),
            Cond::Cmp(a, op, b) => compare_types(a, op, b, types),
        }
    }

    pub fn holds(&self, values: Values<'_>) -> bool {
        match self {
            Cond::Or(a, b) => a.holds(values) || b.holds(values),
            Cond::And(a, b) => a.holds(values) && b.holds(values),
            Cond::Not(a) => !a.holds(values),
            Cond::Cmp(a, op, b) => compare(a, op, b, values),
        }
    }
}

fn compare_types(a: &Atom, op: &str, b: &Atom, types: Lookup<'_>) -> Result<(), String> {
    let ty_of = |atom: &Atom| -> Result<Option<VarTy>, String> {
        Ok(match atom {
            Atom::Var(name) => Some(types(name).ok_or(format!("@{name} isn't a variable"))?),
            Atom::Num(_) => Some(VarTy { ty: Ty::Number, nullable: false }),
            Atom::Str(_) => Some(VarTy { ty: Ty::Text, nullable: false }),
            Atom::Null => None,
        })
    };
    let (ta, tb) = (ty_of(a)?, ty_of(b)?);
    let ordering = op != "==" && op != "!=";
    let (a_ty, b_ty) = match (ta, tb) {
        (None, None) => return Err("null can't be compared with null".into()),
        (Some(t), None) | (None, Some(t)) => {
            let var = if matches!(a, Atom::Null) { b } else { a };
            if ordering {
                return Err(format!("{op} can't be used with null"));
            }
            if !t.nullable {
                return Err(format!("{} can't be null", describe(var)));
            }
            return Ok(());
        }
        (Some(x), Some(y)) => (x.ty, y.ty),
    };
    if ordering {
        if a_ty == Ty::Number && b_ty == Ty::Number {
            return Ok(());
        }
        let bad = if a_ty == Ty::Number { b } else { a };
        return Err(format!("{op} needs numbers, and {} isn't one", describe(bad)));
    }
    let text = |t: &Ty| matches!(t, Ty::Text | Ty::Label(_));
    let fits = |x: &Ty, y: &Ty| (*x == Ty::Number && *y == Ty::Number) || (text(x) && text(y));
    let same = match (&a_ty, &b_ty) {
        (Ty::List(inner), other) | (other, Ty::List(inner)) => fits(inner, other),
        (x, y) => fits(x, y),
    };
    if !same {
        return Err(format!("{} and {} are different types", describe(a), describe(b)));
    }
    // A label can only ever be one of its own choices.
    for (ty, other) in [(&a_ty, b), (&b_ty, a)] {
        let labels = match ty {
            Ty::Label(labels) => Some(labels),
            Ty::List(inner) => match inner.as_ref() {
                Ty::Label(labels) => Some(labels),
                _ => None,
            },
            _ => None,
        };
        if let (Some(labels), Atom::Str(s)) = (labels, other) {
            if !labels.contains(s) {
                return Err(format!("\"{s}\" isn't one of its choices: {}", labels.join(", ")));
            }
        }
    }
    Ok(())
}

fn compare(a: &Atom, op: &str, b: &Atom, values: Values<'_>) -> bool {
    let value = |atom: &Atom| match atom {
        Atom::Var(name) => values(name),
        Atom::Num(n) => Some(serde_json::json!(n)),
        Atom::Str(s) => Some(Value::String(s.clone())),
        Atom::Null => None,
    };
    let (x, y) = (value(a), value(b));
    let equal = |x: &Value, y: &Value| match (number(x), number(y)) {
        (Some(p), Some(q)) => p == q,
        _ => x == y,
    };
    let same = match (&x, &y) {
        (None, None) => true,
        (Some(Value::Array(list)), Some(one)) | (Some(one), Some(Value::Array(list))) => list.iter().any(|item| equal(item, one)),
        (Some(p), Some(q)) => equal(p, q),
        _ => false,
    };
    match op {
        "==" => same,
        "!=" => !same,
        _ => match (x.as_ref().and_then(number), y.as_ref().and_then(number)) {
            (Some(p), Some(q)) => match op {
                ">=" => p >= q,
                "<=" => p <= q,
                ">" => p > q,
                _ => p < q,
            },
            _ => false,
        },
    }
}

impl Calc {
    pub fn check(&self, types: Lookup<'_>) -> Result<(), String> {
        match self {
            Calc::Num(_) => Ok(()),
            Calc::Neg(a) => a.check(types),
            Calc::Bin(a, _, b) => a.check(types).and_then(|()| b.check(types)),
            Calc::Var(name) => match types(name) {
                None => Err(format!("@{name} isn't a variable")),
                Some(t) if t.ty == Ty::Number => Ok(()),
                Some(_) => Err(format!("@{name} isn't a number")),
            },
        }
    }

    pub fn value(&self, values: Values<'_>) -> Result<f64, String> {
        Ok(match self {
            Calc::Num(n) => *n,
            Calc::Neg(a) => -a.value(values)?,
            Calc::Var(name) => values(name).as_ref().and_then(number).ok_or(format!("@{name} has no value"))?,
            Calc::Bin(a, op, b) => {
                let (x, y) = (a.value(values)?, b.value(values)?);
                match op {
                    '+' => x + y,
                    '-' => x - y,
                    '*' => x * y,
                    _ if y == 0.0 => return Err("division by zero".into()),
                    _ => x / y,
                }
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn types(name: &str) -> Option<VarTy> {
        let ty = match name {
            "size" | "price" => Ty::Number,
            "first" => Ty::Text,
            "plan" => Ty::Label(vec!["basic".into(), "pro".into()]),
            "tags" => Ty::List(Box::new(Ty::Text)),
            "home" => Ty::Object,
            "home.city" => Ty::Text,
            _ => return None,
        };
        Some(VarTy { ty, nullable: name != "price" })
    }

    fn values(name: &str) -> Option<Value> {
        match name {
            "size" => Some(json!(50)),
            "plan" => Some(json!("pro")),
            "tags" => Some(json!(["a", "b"])),
            "home.city" => Some(json!("Pune")),
            _ => None,
        }
    }

    fn holds(text: &str) -> bool {
        let c = condition(text).unwrap();
        c.check(&types).unwrap();
        c.holds(&values)
    }

    fn cond_error(text: &str) -> String {
        condition(text).and_then(|c| c.check(&types)).unwrap_err()
    }

    #[test]
    fn conditions_are_boolean_and_evaluate() {
        assert!(holds("@size >= 50"));
        assert!(holds("@size >= 50 && @plan == \"pro\""));
        assert!(holds("@size < 10 || (@plan == 'pro' && !(@size == 1))"));
        assert!(holds("@first == null"), "not given");
        assert!(!holds("@first != null"));
        assert!(holds("@tags == \"a\""), "a list: holds it");
        assert!(holds("@home.city == \"Pune\""));
    }

    #[test]
    fn conditions_are_typesafe_and_take_no_arithmetic() {
        assert!(cond_error("@size + 1 > 2").contains("no arithmetic"));
        assert!(cond_error("1 + 2").contains("no arithmetic"));
        assert!(cond_error("@size").contains("compared"));
        assert!(cond_error("@first > 3").contains("needs numbers"));
        assert!(cond_error("@size == \"ten\"").contains("different types"));
        assert!(cond_error("@plan == \"gold\"").contains("choices"));
        assert!(cond_error("@price == null").contains("can't be null"));
        assert!(cond_error("@nope == 1").contains("isn't a variable"));
        assert!(cond_error("(@size > 1").contains("closed"));
        assert!(cond_error("@size > 1)").contains("no opening"));
        assert!(cond_error("size > 1").contains("isn't allowed"));
        assert!(cond_error("@home == 1").contains("different types"));
    }

    #[test]
    fn calculations_are_arithmetic_and_typesafe() {
        let sum = |text: &str| calculation(text).and_then(|c| c.check(&types).map(|()| c)).and_then(|c| c.value(&values));
        assert_eq!(sum("2 + 3 * 4"), Ok(14.0));
        assert_eq!(sum("(2 + 3) * -4 / 2"), Ok(-10.0));
        assert_eq!(sum("@size * 2"), Ok(100.0));
        assert!(sum("1 / 0").unwrap_err().contains("zero"));
        assert!(sum("@price + 1").unwrap_err().contains("no value"));
        assert!(sum("@first + 1").unwrap_err().contains("isn't a number"));
        assert!(sum("@size > 1").unwrap_err().contains("no comparing"));
        assert!(sum("2 +").unwrap_err().contains("too early"));
        assert!(sum("\"a\" + 1").unwrap_err().contains("only numbers"));
        assert!(sum("cats").unwrap_err().contains("isn't allowed"));
    }
}
