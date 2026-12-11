//! Tagger script, a subset of MusicBrainz Picard's (`picard/script/`), used
//! for file naming.
//!
//! ```text
//! text        ::= [^$%] | '\$' | '\%' | '\(' | '\)' | '\,' | '\\' | '\n' | '\t' | '\uXXXX'
//! argtext     ::= like text, without unescaped '(', ')' and ','
//! variable    ::= '%' [a-zA-Z0-9_:]+ '%'
//! function    ::= '$' [a-zA-Z0-9_]+ '(' (argument (',' argument)*)? ')'
//! expression  ::= (variable | function | text)*
//! argument    ::= (variable | function | argtext)*
//! ```
//!
//! Everything is text; an empty string is false. Variables hold the field's
//! values joined with "; "; `%_name%` is the hidden variable `~name`. The
//! functions behave like Picard's, including Python's slicing rules.

use std::fmt;

use crate::metadata::Metadata;

/// Picard's separator for multiple values in a variable.
const JOINER: &str = "; ";
/// Like Picard, `$pad` adds at most this many characters.
const PAD_MAX_LENGTH: i64 = 1000;

#[derive(Debug, Clone)]
pub struct Script {
    nodes: Vec<Node>,
}

#[derive(Debug, Clone)]
enum Node {
    Text(String),
    Variable(String),
    Function(Function),
}

#[derive(Debug, Clone)]
struct Function {
    name: String,
    args: Vec<Vec<Node>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseError {
    pub line: usize,
    pub column: usize,
    pub message: String,
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}: {}", self.line, self.column, self.message)
    }
}

impl std::error::Error for ParseError {}

/// The functions tuvok knows, with the number of arguments they take:
/// minimum and maximum (`None` for any number).
const FUNCTIONS: &[(&str, usize, Option<usize>)] = &[
    ("if", 2, Some(3)),
    ("if2", 1, None),
    ("left", 2, Some(2)),
    ("right", 2, Some(2)),
    ("lower", 1, Some(1)),
    ("upper", 1, Some(1)),
    ("pad", 3, Some(3)),
    ("strip", 1, Some(1)),
    ("replace", 3, Some(3)),
    ("in", 2, Some(2)),
    ("rreplace", 3, Some(3)),
    ("rsearch", 2, Some(3)),
    ("num", 2, Some(2)),
    ("unset", 1, Some(1)),
    ("set", 2, Some(2)),
    ("get", 1, Some(1)),
    ("trim", 1, Some(2)),
    ("add", 2, None),
    ("sub", 2, None),
    ("div", 2, None),
    ("mod", 2, None),
    ("mul", 2, None),
    ("or", 2, None),
    ("and", 2, None),
    ("not", 1, Some(1)),
    ("eq", 2, Some(2)),
    ("ne", 2, Some(2)),
    ("lt", 2, Some(3)),
    ("lte", 2, Some(3)),
    ("gt", 2, Some(3)),
    ("gte", 2, Some(3)),
    ("len", 1, Some(1)),
    ("firstalphachar", 1, Some(2)),
    ("initials", 1, Some(1)),
    ("firstwords", 2, Some(2)),
    ("startswith", 2, Some(2)),
    ("endswith", 2, Some(2)),
    ("truncate", 2, Some(2)),
    ("swapprefix", 1, None),
    ("delprefix", 1, None),
    ("title", 1, Some(1)),
    ("substr", 2, Some(3)),
    ("year", 1, Some(2)),
    ("month", 1, Some(2)),
    ("day", 1, Some(2)),
];

impl Script {
    pub fn parse(text: &str) -> Result<Script, ParseError> {
        let mut parser = Parser {
            chars: text.chars().collect(),
            pos: 0,
            line: 1,
            column: 1,
        };
        let (nodes, _) = parser.expression(true)?;
        Ok(Script { nodes })
    }

    /// Runs the script. `$set` and `$unset` change `context`.
    pub fn eval(&self, context: &mut Metadata) -> String {
        eval_nodes(&self.nodes, context)
    }
}

struct Parser {
    chars: Vec<char>,
    pos: usize,
    line: usize,
    column: usize,
}

fn is_identifier(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

impl Parser {
    fn read(&mut self) -> Option<char> {
        let c = *self.chars.get(self.pos)?;
        self.pos += 1;
        if c == '\n' {
            self.line += 1;
            self.column = 1;
        } else {
            self.column += 1;
        }
        Some(c)
    }

    fn error(&self, message: impl Into<String>) -> ParseError {
        ParseError {
            line: self.line,
            column: self.column,
            message: message.into(),
        }
    }

    fn end_of_script(&self) -> ParseError {
        self.error("unexpected end of script")
    }

    /// Parses until the end (`top`) or an unescaped `,` or `)`, which is
    /// consumed and returned.
    fn expression(&mut self, top: bool) -> Result<(Vec<Node>, Option<char>), ParseError> {
        let mut nodes = Vec::new();
        let mut text = String::new();
        loop {
            let Some(c) = self.read() else {
                if top {
                    break;
                }
                return Err(self.end_of_script());
            };
            match c {
                ',' | ')' if !top => {
                    if !text.is_empty() {
                        nodes.push(Node::Text(std::mem::take(&mut text)));
                    }
                    return Ok((nodes, Some(c)));
                }
                '(' if !top => return Err(self.error("unexpected character '('")),
                '$' | '%' => {
                    if !text.is_empty() {
                        nodes.push(Node::Text(std::mem::take(&mut text)));
                    }
                    if c == '$' {
                        if let Some(node) = self.function()? {
                            nodes.push(node);
                        }
                    } else {
                        nodes.push(self.variable()?);
                    }
                }
                '\\' => text.push(self.escape()?),
                c => text.push(c),
            }
        }
        if !text.is_empty() {
            nodes.push(Node::Text(text));
        }
        Ok((nodes, None))
    }

    fn escape(&mut self) -> Result<char, ParseError> {
        match self.read() {
            None => Err(self.end_of_script()),
            Some('n') => Ok('\n'),
            Some('t') => Ok('\t'),
            Some('u') => {
                let mut hex = String::new();
                for _ in 0..4 {
                    hex.push(self.read().ok_or_else(|| self.end_of_script())?);
                }
                u32::from_str_radix(&hex, 16)
                    .ok()
                    .and_then(char::from_u32)
                    .ok_or_else(|| self.error(format!("invalid unicode character '\\u{hex}'")))
            }
            Some(c) if "$%(),\\".contains(c) => Ok(c),
            Some(c) => Err(self.error(format!("unexpected character '{c}'"))),
        }
    }

    fn variable(&mut self) -> Result<Node, ParseError> {
        let mut name = String::new();
        loop {
            match self.read() {
                None => return Err(self.end_of_script()),
                Some('%') => return Ok(Node::Variable(name)),
                Some(c) if is_identifier(c) || c == ':' => name.push(c),
                Some(c) => return Err(self.error(format!("unexpected character '{c}'"))),
            }
        }
    }

    /// Parses a function call after the `$`. `$noop(...)` gives nothing.
    fn function(&mut self) -> Result<Option<Node>, ParseError> {
        let (line, column) = (self.line, self.column.saturating_sub(1));
        let mut name = String::new();
        loop {
            match self.read() {
                None => return Err(self.end_of_script()),
                Some('(') => break,
                Some(c) if is_identifier(c) => name.push(c),
                Some(c) => return Err(self.error(format!("unexpected character '{c}'"))),
            }
        }
        let at = |message: String| ParseError { line, column, message };
        if name == "noop" {
            self.skip_noop()?;
            return Ok(None);
        }
        let Some(&(_, min, max)) = FUNCTIONS.iter().find(|(n, ..)| *n == name) else {
            return Err(at(format!("unknown function ${name}")));
        };
        let mut args = Vec::new();
        loop {
            let (arg, end) = self.expression(false)?;
            args.push(arg);
            if end == Some(')') {
                break;
            }
        }
        // `$f()` has no arguments, not one empty one.
        if args.len() == 1 && args[0].is_empty() {
            args.clear();
        }
        if args.len() < min || max.is_some_and(|max| args.len() > max) {
            let expected = match max {
                Some(max) if max == min => format!("exactly {min}"),
                Some(max) => format!("between {min} and {max}"),
                None => format!("at least {min}"),
            };
            return Err(at(format!(
                "wrong number of arguments for ${name}: expected {expected}, got {}",
                args.len()
            )));
        }
        Ok(Some(Node::Function(Function { name, args })))
    }

    /// Skips the arguments of `$noop` without parsing them.
    fn skip_noop(&mut self) -> Result<(), ParseError> {
        let mut depth = 1;
        while depth > 0 {
            match self.read() {
                None => return Err(self.end_of_script()),
                Some('\\') => {
                    self.read();
                }
                Some('(') => depth += 1,
                Some(')') => depth -= 1,
                Some(_) => {}
            }
        }
        Ok(())
    }
}

fn eval_nodes(nodes: &[Node], context: &mut Metadata) -> String {
    let mut out = String::new();
    for node in nodes {
        match node {
            Node::Text(text) => out.push_str(text),
            Node::Variable(name) => out.push_str(&get(context, name)),
            Node::Function(function) => out.push_str(&call(function, context)),
        }
    }
    out
}

/// `_name` is the hidden variable `~name`.
fn variable_name(name: &str) -> String {
    match name.strip_prefix('_') {
        Some(rest) => format!("~{rest}"),
        None => name.to_string(),
    }
}

fn get(context: &Metadata, name: &str) -> String {
    context.get(&variable_name(name)).map(|v| v.join(JOINER)).unwrap_or_default()
}

fn truth(value: bool) -> String {
    if value { "1".into() } else { String::new() }
}

/// Python's `int()`: surrounding whitespace allowed.
fn int(text: &str) -> Option<i64> {
    text.trim().parse().ok()
}

/// Python's `text[start:end]` on characters.
fn slice(text: &str, start: Option<i64>, end: Option<i64>) -> String {
    let chars: Vec<char> = text.chars().collect();
    let len = chars.len() as i64;
    let index = |i: i64| if i < 0 { (len + i).max(0) } else { i.min(len) };
    let start = start.map_or(0, index);
    let end = end.map_or(len, index);
    if start >= end {
        return String::new();
    }
    chars[start as usize..end as usize].iter().collect()
}

fn call(function: &Function, context: &mut Metadata) -> String {
    let args = &function.args;
    // Conditionals evaluate only what they need.
    match function.name.as_str() {
        "if" => {
            return if !eval_nodes(&args[0], context).is_empty() {
                eval_nodes(&args[1], context)
            } else if let Some(other) = args.get(2) {
                eval_nodes(other, context)
            } else {
                String::new()
            };
        }
        "if2" => {
            for arg in args {
                let value = eval_nodes(arg, context);
                if !value.is_empty() {
                    return value;
                }
            }
            return String::new();
        }
        _ => {}
    }
    let a: Vec<String> = args.iter().map(|arg| eval_nodes(arg, context)).collect();
    let arg = |i: usize| a.get(i).map(String::as_str);
    match function.name.as_str() {
        "left" => match int(&a[1]) {
            Some(n) => slice(&a[0], None, Some(n)),
            None => String::new(),
        },
        "right" => match int(&a[1]).and_then(i64::checked_neg) {
            Some(0) | None => String::new(),
            Some(n) => slice(&a[0], Some(n), None),
        },
        "lower" => a[0].to_lowercase(),
        "upper" => a[0].to_uppercase(),
        "pad" => match int(&a[1]) {
            Some(length) => {
                let missing = length.min(PAD_MAX_LENGTH).saturating_sub(a[0].chars().count() as i64);
                format!("{}{}", a[2].repeat(missing.max(0) as usize), a[0])
            }
            None => String::new(),
        },
        "strip" => a[0].split_whitespace().collect::<Vec<_>>().join(" "),
        "replace" => {
            if a[1].is_empty() {
                // Python inserts the replacement between all characters.
                let mut out = a[2].clone();
                for c in a[0].chars() {
                    out.push(c);
                    out.push_str(&a[2]);
                }
                out
            } else {
                a[0].replace(&a[1], &a[2])
            }
        }
        "in" => truth(a[0].contains(&a[1])),
        "rreplace" => match regex::Regex::new(&a[1]) {
            Ok(re) => re.replace_all(&a[0], python_replacement(&a[2]).as_str()).into_owned(),
            Err(_) => a[0].clone(),
        },
        "rsearch" => rsearch(&a[0], &a[1], arg(2)),
        "num" => {
            let Some(length) = int(&a[1]) else {
                return String::new();
            };
            let width = length.clamp(0, 20) as usize;
            format!("{:0width$}", int(&a[0]).unwrap_or(0))
        }
        "unset" => {
            unset(context, &a[0]);
            String::new()
        }
        "set" => {
            if a[1].is_empty() {
                unset(context, &a[0]);
            } else {
                context.set(&variable_name(&a[0]), vec![a[1].clone()]);
            }
            String::new()
        }
        "get" => get(context, &a[0]),
        "trim" => match arg(1).filter(|c| !c.is_empty()) {
            Some(chars) => a[0].trim_matches(|c| chars.contains(c)).to_string(),
            None => a[0].trim().to_string(),
        },
        "add" => arithmetic(&a, |x, y| x.checked_add(y)),
        "sub" => arithmetic(&a, |x, y| x.checked_sub(y)),
        "mul" => arithmetic(&a, |x, y| x.checked_mul(y)),
        // Python rounds division down and gives `%` the divisor's sign.
        // Overflow, which Python's big integers don't have, gives nothing.
        "div" => arithmetic(&a, |x, y| {
            let q = x.checked_div(y)?;
            let r = x.checked_rem(y)?;
            Some(if r != 0 && (r < 0) != (y < 0) { q - 1 } else { q })
        }),
        "mod" => arithmetic(&a, |x, y| {
            // Only `i64::MIN % -1` overflows, and it's 0.
            let r = if y == -1 { 0 } else { x.checked_rem(y)? };
            Some(if r != 0 && (r < 0) != (y < 0) { r + y } else { r })
        }),
        "or" => truth(a.iter().any(|v| !v.is_empty())),
        "and" => truth(a.iter().all(|v| !v.is_empty())),
        "not" => truth(a[0].is_empty()),
        "eq" => truth(a[0] == a[1]),
        "ne" => truth(a[0] != a[1]),
        "lt" => compare(&a[0], &a[1], arg(2), |o| o.is_lt()),
        "lte" => compare(&a[0], &a[1], arg(2), |o| o.is_le()),
        "gt" => compare(&a[0], &a[1], arg(2), |o| o.is_gt()),
        "gte" => compare(&a[0], &a[1], arg(2), |o| o.is_ge()),
        "len" => a[0].chars().count().to_string(),
        "firstalphachar" => {
            let nonalpha = arg(1).unwrap_or("#");
            match a[0].chars().next() {
                Some(c) if c.is_alphabetic() => c.to_uppercase().collect(),
                _ => nonalpha.to_string(),
            }
        }
        "initials" => a[0]
            .split(' ')
            .filter_map(|word| word.chars().next())
            .filter(|c| c.is_alphabetic())
            .collect(),
        "firstwords" => {
            let length = int(&a[1]).unwrap_or(0);
            let chars: Vec<char> = a[0].chars().collect();
            if (chars.len() as i64) <= length {
                return a[0].clone();
            }
            let index = if length < 0 { chars.len() as i64 + length } else { length };
            if index < 0 {
                return String::new();
            }
            let head = slice(&a[0], None, Some(length));
            if chars[index as usize] == ' ' {
                head.trim_end().to_string()
            } else {
                head.rsplit_once(' ').map(|(h, _)| h.trim_end().to_string()).unwrap_or_default()
            }
        }
        "startswith" => truth(a[0].starts_with(&a[1])),
        "endswith" => truth(a[0].ends_with(&a[1])),
        "truncate" => slice(&a[0], None, int(&a[1])).trim_end().to_string(),
        "swapprefix" => match delete_prefix(&a[0], &a[1..]) {
            (rest, Some(prefix)) => format!("{rest}, {prefix}"),
            (rest, None) => rest,
        },
        "delprefix" => delete_prefix(&a[0], &a[1..]).0,
        "title" => title(&a[0]),
        "substr" => {
            let bound = |i: usize| arg(i).filter(|s| !s.is_empty()).and_then(int);
            slice(&a[0], bound(1), bound(2))
        }
        "year" => date_part(&a[0], arg(1), 0),
        "month" => date_part(&a[0], arg(1), 1),
        "day" => date_part(&a[0], arg(1), 2),
        name => unreachable!("unknown function ${name}"),
    }
}

fn unset(context: &mut Metadata, name: &str) {
    let name = variable_name(name);
    // `performer:*` and the like remove all such fields.
    if let Some(prefix) = ["performer:*", "comment:*", "lyrics:*"]
        .contains(&name.as_str())
        .then(|| &name[..name.len() - 1])
    {
        let names: Vec<String> = context.names().filter(|n| n.starts_with(prefix)).map(String::from).collect();
        for n in names {
            context.remove(&n);
        }
    } else {
        context.remove(&name);
    }
}

fn arithmetic(args: &[String], op: impl Fn(i64, i64) -> Option<i64>) -> String {
    let mut numbers = args.iter().map(|a| int(a));
    let Some(Some(mut result)) = numbers.next() else {
        return String::new();
    };
    for n in numbers {
        match n.and_then(|n| op(result, n)) {
            Some(r) => result = r,
            None => return String::new(),
        }
    }
    result.to_string()
}

/// Compares as integers if both are, else as numbers, else as text, unless
/// `kind` says how: `int`, `float`, `text` or `nocase`.
fn compare(x: &str, y: &str, kind: Option<&str>, test: impl Fn(std::cmp::Ordering) -> bool) -> String {
    let float = |s: &str| s.trim().parse::<f64>().ok();
    let ordering = match kind.filter(|k| !k.is_empty()).unwrap_or("auto") {
        "auto" => match (int(x), int(y)) {
            (Some(a), Some(b)) => Some(a.cmp(&b)),
            _ => match (float(x), float(y)) {
                (Some(a), Some(b)) => a.partial_cmp(&b),
                _ => Some(x.cmp(y)),
            },
        },
        "text" => Some(x.cmp(y)),
        "nocase" => Some(x.to_lowercase().cmp(&y.to_lowercase())),
        "int" => int(x).zip(int(y)).map(|(a, b)| a.cmp(&b)),
        "float" => float(x).zip(float(y)).and_then(|(a, b)| a.partial_cmp(&b)),
        _ => None,
    };
    truth(ordering.is_some_and(test))
}

/// Converts a Python `re.sub` replacement (`\1`, `\g<name>`) to the regex
/// crate's syntax.
fn python_replacement(replacement: &str) -> String {
    let mut out = String::new();
    let mut chars = replacement.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '$' => out.push_str("$$"),
            '\\' => match chars.next() {
                Some(d) if d.is_ascii_digit() => {
                    let mut group = d.to_string();
                    if let Some(&e) = chars.peek()
                        && e.is_ascii_digit()
                    {
                        group.push(e);
                        chars.next();
                    }
                    out.push_str(&format!("${{{group}}}"));
                }
                Some('g') if chars.peek() == Some(&'<') => {
                    chars.next();
                    let group: String = chars.by_ref().take_while(|&c| c != '>').collect();
                    out.push_str(&format!("${{{group}}}"));
                }
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some('\\') => out.push('\\'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            },
            c => out.push(c),
        }
    }
    out
}

/// The group (a number or name) of the first match, or the first group that
/// matched, or the whole match.
fn rsearch(text: &str, pattern: &str, group: Option<&str>) -> String {
    let Ok(re) = regex::Regex::new(pattern) else {
        return String::new();
    };
    let Some(captures) = re.captures(text) else {
        return String::new();
    };
    match group.filter(|g| !g.is_empty()) {
        Some(g) => {
            let m = match g.trim().parse::<usize>() {
                Ok(n) => captures.get(n),
                Err(_) => captures.name(g.trim()),
            };
            m.map(|m| m.as_str().to_string()).unwrap_or_default()
        }
        None => captures
            .iter()
            .skip(1)
            .flatten()
            .next()
            .or_else(|| captures.get(0))
            .map(|m| m.as_str().to_string())
            .unwrap_or_default(),
    }
}

/// Removes one of `prefixes` ("A" and "The" if none are given) followed by
/// whitespace from the start of the trimmed text. Returns the rest and the
/// prefix removed.
fn delete_prefix(text: &str, prefixes: &[String]) -> (String, Option<String>) {
    let defaults = ["A".to_string(), "The".to_string()];
    let prefixes = if prefixes.is_empty() { &defaults[..] } else { prefixes };
    let text = text.trim();
    for prefix in prefixes {
        if let Some(rest) = text.strip_prefix(prefix.as_str()) {
            let trimmed = rest.trim_start();
            if trimmed.len() < rest.len() {
                return (trimmed.to_string(), Some(prefix.clone()));
            }
        }
    }
    (text.to_string(), None)
}

/// Picard's title case: upper-cases the first letter of each word, keeping
/// the rest. Words are separated by spaces and punctuation, except an
/// apostrophe after a letter.
fn title(text: &str) -> String {
    let mut chars = text.chars();
    let Some(first) = chars.next() else {
        return String::new();
    };
    // Python's capitalize() also lower-cases the rest, but only of the
    // single character here.
    let mut out: String = first.to_uppercase().collect();
    let mut previous = first;
    let mut capital = false;
    for c in chars {
        if "’'".contains(c) && previous.is_alphabetic() {
            capital = false;
            out.push(c);
        } else if c.is_whitespace() || (!c.is_alphanumeric() && !c.is_control()) {
            capital = true;
            out.push(c);
        } else if capital && c.is_alphabetic() {
            capital = false;
            out.extend(c.to_uppercase());
        } else {
            capital = false;
            out.push(c);
        }
        previous = c;
    }
    out
}

/// Part of a date split on non-digits: 0 year, 1 month, 2 day, with the
/// parts in `order` ("ymd", "mdy" or "dmy").
fn date_part(date: &str, order: Option<&str>, part: usize) -> String {
    let mut parts: Vec<&str> = date.trim().split(|c: char| !c.is_ascii_digit()).collect();
    parts.extend(["", "", ""]);
    let (y, m, d) = match order.unwrap_or("ymd").to_lowercase().as_str() {
        "dmy" => (parts[2], parts[1], parts[0]),
        "mdy" => (parts[2], parts[0], parts[1]),
        _ => (parts[0], parts[1], parts[2]),
    };
    [y, m, d][part].to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run_with(script: &str, fields: &[(&str, &[&str])]) -> String {
        let mut context = Metadata::new();
        for (name, values) in fields {
            context.set(name, values.iter().map(|v| v.to_string()).collect());
        }
        Script::parse(script).unwrap().eval(&mut context)
    }

    fn run(script: &str) -> String {
        run_with(script, &[])
    }

    fn error(script: &str) -> String {
        Script::parse(script).unwrap_err().to_string()
    }

    /// The examples from Picard's function documentation.
    #[test]
    fn picard_examples() {
        let cases = [
            ("$if(a,b,c)", "b"),
            ("$if(,b,c)", "c"),
            ("$if(,b)", ""),
            ("$if2(,,a,b)", "a"),
            ("$left(abcd,2)", "ab"),
            ("$left(abcd,-1)", "abc"),
            ("$right(abcd,2)", "cd"),
            ("$right(abcd,-1)", "bcd"),
            ("$pad(7,3,0)", "007"),
            ("$pad(abc,5,xy)", "xyxyabc"),
            ("$strip(  a   b  )", "a b"),
            ("$replace(abcabc,b,x)", "axcaxc"),
            (r"$rreplace(a1b22,\\d+,#)", "a#b#"),
            (r"$rsearch(a: 1,a: \(\\d+\))", "1"),
            (r"$rsearch(a: 2,\(\\w+\): \(\\d+\),1)", "a"),
            (r"$rsearch(a: 3,\(\\w+\): \(\\d+\),2)", "3"),
            (r"$rsearch(a: 4,a: \(?P<n>\\d+\),n)", "4"),
            (r"$rsearch(a: none,a\(: \\d+\)?)", "a"),
            (r"$rsearch(a: /5,a: \(\\d+\)?/\\d+,1)", ""),
            ("$num(7,3)", "007"),
            ("$num(12,1)", "12"),
            ("$set(a,x)$unset(a)$len(%a%)", "0"),
            ("$set(a,x)$set(a,)$len(%a%)", "0"),
            ("$set(a,b)$set(b,c)$get(%a%)", "c"),
            ("$trim(  a )", "a"),
            ("$trim(--a-,-)", "a"),
            ("$add(1,2,3)", "6"),
            ("$sub(10,3,2)", "5"),
            ("$div(10,3,2)", "1"),
            ("$mod(34,20,6)", "2"),
            ("$mul(2,3,4)", "24"),
            ("$div(-7,2)", "-4"),
            ("$mod(-7,2)", "1"),
            ("$mod(7,-2)", "-1"),
            ("$div(-9223372036854775808,-1)", ""),
            ("$mod(-9223372036854775808,-1)", "0"),
            ("$mod(-1,-9223372036854775808)", "-1"),
            ("$right(abc,-9223372036854775808)", ""),
            ("$pad(a,-9223372036854775808,x)", "a"),
            ("$or(,0)", "1"),
            ("$or(,)", ""),
            ("$and(a,0)", "1"),
            ("$and(a,)", ""),
            ("$not(0)", ""),
            ("$not(%a%)", "1"),
            ("$eq(a,a)", "1"),
            ("$eq(a,A)", ""),
            ("$ne(a,A)", "1"),
            ("$lt(2,10)", "1"),
            ("$lt(2,10,text)", ""),
            ("$lte(2,10)", "1"),
            ("$gt(10,9)", "1"),
            ("$gt(10,9,text)", ""),
            ("$gte(a,A,nocase)", "1"),
            ("$gte(a,B,nocase)", ""),
            ("$firstalphachar(abc)", "A"),
            ("$firstalphachar(1abc)", "#"),
            ("$firstalphachar(1abc,0)", "0"),
            ("$initials(ab cd ef)", "ace"),
            ("$firstwords(ab cd ef,5)", "ab cd"),
            ("$firstwords(ab cd ef,4)", "ab"),
            ("$truncate(abcdef,3)", "abc"),
            ("$truncate(ab cd,3)", "ab"),
            ("$swapprefix(a b,a,c)", "b, a"),
            ("$delprefix(a b,a,c)", "b"),
            ("$title(aBc deF ghi)", "ABc DeF Ghi"),
            ("$substr(abcdef,1,3)", "bc"),
            ("$substr(abcdef,-2)", "ef"),
            ("$year(2020-02-05)", "2020"),
            ("$month(05/02/2020,dmy)", "02"),
            ("$day(02/05/2020,mdy)", "05"),
        ];
        for (script, expected) in cases {
            assert_eq!(run(script), expected, "{script}");
        }
    }

    #[test]
    fn variables_and_text() {
        let fields: &[(&str, &[&str])] = &[("artists", &["A", "B"]), ("~multiartist", &["1"])];
        assert_eq!(run_with("%artists% - %_multiartist% - %missing%.", fields), "A; B - 1 - .");
        // Commas and parentheses are text outside of functions.
        assert_eq!(run("a, b (c)"), "a, b (c)");
        assert_eq!(run(r"\$\%\(\)\,\\\u00e9\n"), "$%(),\\é\n");
        assert_eq!(run("$noop(anything $(at) all%)x"), "x");
        assert_eq!(run("$swapprefix(The Beatles)"), "Beatles, The");
        assert_eq!(run("$title(children's music)"), "Children's Music");
    }

    #[test]
    fn picard_default_naming() {
        let script = "$if2(%albumartist%,%artist%)/\
            $if(%albumartist%,%album%/,)\
            $if($gt(%totaldiscs%,1),%discnumber%-,)\
            $if($and(%albumartist%,%tracknumber%),$num(%tracknumber%,2) ,)\
            $if(%_multiartist%,%artist% - ,)\
            %title%";
        let fields: &[(&str, &[&str])] = &[
            ("albumartist", &["The Prodigy"]),
            ("album", &["The Fat of the Land"]),
            ("tracknumber", &["1"]),
            ("totaldiscs", &["1"]),
            ("title", &["Smack My Bitch Up"]),
        ];
        assert_eq!(run_with(script, fields), "The Prodigy/The Fat of the Land/01 Smack My Bitch Up");
    }

    #[test]
    fn errors() {
        assert_eq!(error("$foo(a)"), "1:1: unknown function $foo");
        assert_eq!(error("x\n $if(a)"), "2:2: wrong number of arguments for $if: expected between 2 and 3, got 1");
        assert_eq!(error("$if(a,b"), "1:8: unexpected end of script");
        assert_eq!(error("%art ist%"), "1:6: unexpected character ' '");
        assert_eq!(error("$if(a(,b)"), "1:7: unexpected character '('");
        assert_eq!(error(r"\q"), "1:3: unexpected character 'q'");
    }
}
