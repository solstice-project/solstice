//! A TOML reader: the chassis declaration and the role table are TOML files.
//!
//! [`parse`] reads a whole document into a [`Table`].  Tables keep their keys in the order the
//! document gives them, since the files' readers walk rows in that order.  The reader takes all
//! of TOML 1.0's syntax; a date or a time is kept as the text the document wrote
//! ([`Value::Datetime`]), which is what its readers want of it.

use std::fmt;

/// One value of a document.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    String(String),
    /// Wider than TOML's 64-bit signed integer: the role table writes 64-bit unsigned addresses.
    Integer(i128),
    Float(f64),
    Boolean(bool),
    /// A date, a time or both, as written.
    Datetime(String),
    Array(Vec<Value>),
    Table(Table),
}

impl Value {
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::String(s) => Some(s),
            _ => None,
        }
    }

    /// The integer, when it is one that fits 64 signed bits.
    pub fn as_integer(&self) -> Option<i64> {
        match self {
            Value::Integer(n) => i64::try_from(*n).ok(),
            _ => None,
        }
    }

    /// The integer, when it is one that fits 64 unsigned bits.
    pub fn as_u64(&self) -> Option<u64> {
        match self {
            Value::Integer(n) => u64::try_from(*n).ok(),
            _ => None,
        }
    }

    pub fn as_float(&self) -> Option<f64> {
        match self {
            Value::Float(f) => Some(*f),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Value::Boolean(b) => Some(*b),
            _ => None,
        }
    }

    pub fn as_array(&self) -> Option<&[Value]> {
        match self {
            Value::Array(a) => Some(a),
            _ => None,
        }
    }

    pub fn as_table(&self) -> Option<&Table> {
        match self {
            Value::Table(t) => Some(t),
            _ => None,
        }
    }

    /// What kind of value this is, for a message.
    pub fn kind(&self) -> &'static str {
        match self {
            Value::String(_) => "string",
            Value::Integer(_) => "integer",
            Value::Float(_) => "float",
            Value::Boolean(_) => "boolean",
            Value::Datetime(_) => "date-time",
            Value::Array(_) => "array",
            Value::Table(_) => "table",
        }
    }
}

/// A table: keys and their values, in the document's order.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Table {
    entries: Vec<(String, Value)>,
}

impl Table {
    pub fn new() -> Self {
        Table::default()
    }

    pub fn get(&self, key: &str) -> Option<&Value> {
        self.entries.iter().find(|(k, _)| k == key).map(|(_, v)| v)
    }

    pub fn get_mut(&mut self, key: &str) -> Option<&mut Value> {
        self.entries.iter_mut().find(|(k, _)| k == key).map(|(_, v)| v)
    }

    pub fn contains_key(&self, key: &str) -> bool {
        self.get(key).is_some()
    }

    /// Set `key`, in place when the table has it and at the end when it does not.
    pub fn insert(&mut self, key: &str, value: Value) {
        match self.get_mut(key) {
            Some(slot) => *slot = value,
            None => self.entries.push((key.to_string(), value)),
        }
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, &Value)> {
        self.entries.iter().map(|(k, v)| (k.as_str(), v))
    }

    pub fn keys(&self) -> impl Iterator<Item = &str> {
        self.entries.iter().map(|(k, _)| k.as_str())
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The sub-table `key`, when the table has one.
    pub fn table(&self, key: &str) -> Option<&Table> {
        self.get(key).and_then(Value::as_table)
    }
}

/// Why a document does not parse, and the line it stops at.
#[derive(Clone, Debug, PartialEq)]
pub struct Error {
    pub line: usize,
    pub message: String,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} (at line {})", self.message, self.line)
    }
}

impl std::error::Error for Error {}

/// The deepest nesting of arrays and tables a document may have, the JSON reader's limit: deeper
/// is refused, so a hostile document cannot exhaust the stack of the parser (or of the value's
/// drop).  The tables a header or a dotted key names count as brackets do.
pub const DEPTH_MAX: usize = crate::json::DEPTH_MAX;

/// Read a whole document.
pub fn parse(text: &str) -> Result<Table, Error> {
    Parser { chars: text.chars().collect(), at: 0, line: 1, depth: 0 }.document()
}

/// How a table came to be, which decides what may still be added to it.
#[derive(Clone, Copy, PartialEq)]
enum Made {
    /// By a `[header]`.
    Header,
    /// On the way to a deeper header or a dotted key.
    Implicit,
    /// By a dotted key of a key/value pair.
    Dotted,
}

struct Parser {
    chars: Vec<char>,
    at: usize,
    line: usize,
    /// The arrays and tables open at `at`, the document's own table not counted.
    depth: usize,
}

impl Parser {
    fn err<T>(&self, message: impl Into<String>) -> Result<T, Error> {
        Err(Error { line: self.line, message: message.into() })
    }

    /// Go `by` arrays or tables deeper, refused past [`DEPTH_MAX`].
    fn deepen(&mut self, by: usize) -> Result<(), Error> {
        if self.depth + by > DEPTH_MAX {
            return self.err(format!("nested more than {DEPTH_MAX} deep"));
        }
        self.depth += by;
        Ok(())
    }

    fn peek(&self) -> Option<char> {
        self.chars.get(self.at).copied()
    }

    fn peek_at(&self, ahead: usize) -> Option<char> {
        self.chars.get(self.at + ahead).copied()
    }

    fn looking_at(&self, text: &str) -> bool {
        text.chars().enumerate().all(|(i, c)| self.peek_at(i) == Some(c))
    }

    fn bump(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.at += 1;
        if c == '\n' {
            self.line += 1;
        }
        Some(c)
    }

    fn skip_blanks(&mut self) {
        while matches!(self.peek(), Some(' ') | Some('\t')) {
            self.at += 1;
        }
    }

    /// The rest of a line after a value or a header: blanks, a comment, the line's end.
    fn end_of_line(&mut self) -> Result<(), Error> {
        self.skip_blanks();
        if self.peek() == Some('#') {
            while !matches!(self.peek(), None | Some('\n')) {
                self.at += 1;
            }
        }
        match self.peek() {
            None => Ok(()),
            Some('\n') => {
                self.bump();
                Ok(())
            }
            Some('\r') if self.peek_at(1) == Some('\n') => {
                self.at += 1;
                self.bump();
                Ok(())
            }
            Some(c) => self.err(format!("expected the end of the line, found {c:?}")),
        }
    }

    /// Blanks, line ends and comments, as an array allows between its values.
    fn skip_lines(&mut self) {
        loop {
            match self.peek() {
                Some(' ') | Some('\t') | Some('\r') | Some('\n') => {
                    self.bump();
                }
                Some('#') => {
                    while !matches!(self.peek(), None | Some('\n')) {
                        self.at += 1;
                    }
                }
                _ => return,
            }
        }
    }

    fn document(mut self) -> Result<Table, Error> {
        let mut root = Table::new();
        // The tables the document made, by path, and how: a header may not name one twice.
        let mut made: Vec<(Vec<String>, Made)> = Vec::new();
        let mut current: Vec<String> = Vec::new();
        loop {
            self.skip_lines();
            let line = self.line;
            match self.peek() {
                None => return Ok(root),
                Some('[') => {
                    let array = self.peek_at(1) == Some('[');
                    self.at += if array { 2 } else { 1 };
                    self.skip_blanks();
                    let path = self.key()?;
                    self.depth = 0;
                    self.deepen(path.len())?;
                    self.skip_blanks();
                    let close = if array { "]]" } else { "]" };
                    if !self.looking_at(close) {
                        return self.err(format!("expected {close} after a table's name"));
                    }
                    self.at += close.len();
                    self.end_of_line()?;
                    header(&mut root, &mut made, &path, array).map_err(|message| Error { line, message })?;
                    current = path;
                }
                Some(_) => {
                    let key = self.key()?;
                    self.skip_blanks();
                    if self.peek() != Some('=') {
                        return self.err(format!("expected = after the key {}", key.join(".")));
                    }
                    self.at += 1;
                    self.skip_blanks();
                    let value = self.value_of(&key)?;
                    self.end_of_line()?;
                    let table = match walk(&mut root, &current) {
                        Some(t) => t,
                        None => return Err(Error { line, message: "the current table is not a table".into() }),
                    };
                    let mut prefix = current.clone();
                    assign(table, &key, value, &mut prefix, &mut made).map_err(|message| Error { line, message })?;
                }
            }
        }
    }

    /// A key: bare, quoted, or several of them joined by dots.
    fn key(&mut self) -> Result<Vec<String>, Error> {
        let mut parts = Vec::new();
        loop {
            self.skip_blanks();
            let part = match self.peek() {
                Some('"') => {
                    self.at += 1;
                    self.basic_string()?
                }
                Some('\'') => {
                    self.at += 1;
                    self.literal_string()?
                }
                Some(c) if c.is_ascii_alphanumeric() || c == '_' || c == '-' => {
                    let start = self.at;
                    while matches!(self.peek(), Some(c) if c.is_ascii_alphanumeric() || c == '_' || c == '-') {
                        self.at += 1;
                    }
                    self.chars[start..self.at].iter().collect()
                }
                Some(c) => return self.err(format!("expected a key, found {c:?}")),
                None => return self.err("expected a key, found the end of the document"),
            };
            parts.push(part);
            self.skip_blanks();
            if self.peek() == Some('.') {
                self.at += 1;
            } else {
                return Ok(parts);
            }
        }
    }

    /// The value of `key`, inside the tables the key's dots open.
    fn value_of(&mut self, key: &[String]) -> Result<Value, Error> {
        let dots = key.len() - 1;
        self.deepen(dots)?;
        let v = self.value()?;
        self.depth -= dots;
        Ok(v)
    }

    fn value(&mut self) -> Result<Value, Error> {
        if matches!(self.peek(), Some('[') | Some('{')) {
            self.deepen(1)?;
            let v = self.nested()?;
            self.depth -= 1;
            return Ok(v);
        }
        self.nested()
    }

    fn nested(&mut self) -> Result<Value, Error> {
        match self.peek() {
            None => self.err("expected a value, found the end of the document"),
            Some('"') => {
                if self.looking_at("\"\"\"") {
                    self.at += 3;
                    self.multiline_basic_string().map(Value::String)
                } else {
                    self.at += 1;
                    self.basic_string().map(Value::String)
                }
            }
            Some('\'') => {
                if self.looking_at("'''") {
                    self.at += 3;
                    self.multiline_literal_string().map(Value::String)
                } else {
                    self.at += 1;
                    self.literal_string().map(Value::String)
                }
            }
            Some('[') => {
                self.at += 1;
                let mut items = Vec::new();
                loop {
                    self.skip_lines();
                    if self.peek() == Some(']') {
                        self.at += 1;
                        return Ok(Value::Array(items));
                    }
                    items.push(self.value()?);
                    self.skip_lines();
                    match self.peek() {
                        Some(',') => self.at += 1,
                        Some(']') => {}
                        _ => return self.err("expected , or ] in an array"),
                    }
                }
            }
            Some('{') => {
                self.at += 1;
                let mut table = Table::new();
                let mut made = Vec::new();
                self.skip_blanks();
                if self.peek() == Some('}') {
                    self.at += 1;
                    return Ok(Value::Table(table));
                }
                loop {
                    let key = self.key()?;
                    self.skip_blanks();
                    if self.peek() != Some('=') {
                        return self.err(format!("expected = after the key {}", key.join(".")));
                    }
                    self.at += 1;
                    self.skip_blanks();
                    let value = self.value_of(&key)?;
                    if let Err(message) = assign(&mut table, &key, value, &mut Vec::new(), &mut made) {
                        return self.err(message);
                    }
                    self.skip_blanks();
                    match self.peek() {
                        Some(',') => self.at += 1,
                        Some('}') => {
                            self.at += 1;
                            return Ok(Value::Table(table));
                        }
                        _ => return self.err("expected , or } in an inline table"),
                    }
                }
            }
            Some(_) => self.scalar(),
        }
    }

    /// A boolean, a number, or a date and time: everything up to the next delimiter.
    fn scalar(&mut self) -> Result<Value, Error> {
        let start = self.at;
        while let Some(c) = self.peek() {
            let more = match c {
                ',' | ']' | '}' | '#' | '\n' | '\r' | '\t' => false,
                // A date and its time may be parted by one blank.
                ' ' => {
                    let so_far: String = self.chars[start..self.at].iter().collect();
                    is_date(&so_far) && matches!(self.peek_at(1), Some(d) if d.is_ascii_digit())
                }
                _ => true,
            };
            if !more {
                break;
            }
            self.at += 1;
        }
        let text: String = self.chars[start..self.at].iter().collect();
        match text.as_str() {
            "" => return self.err("expected a value"),
            "true" => return Ok(Value::Boolean(true)),
            "false" => return Ok(Value::Boolean(false)),
            "inf" | "+inf" => return Ok(Value::Float(f64::INFINITY)),
            "-inf" => return Ok(Value::Float(f64::NEG_INFINITY)),
            "nan" | "+nan" | "-nan" => return Ok(Value::Float(f64::NAN)),
            _ => {}
        }
        if is_date(&text) || is_time(&text) {
            return Ok(Value::Datetime(text));
        }
        match number(&text) {
            Some(v) => Ok(v),
            None => self.err(format!("{text:?} is not a value")),
        }
    }

    /// A basic string, after its opening quote.
    fn basic_string(&mut self) -> Result<String, Error> {
        let mut out = String::new();
        loop {
            if matches!(self.peek(), None | Some('\n')) {
                return self.err("a string is not closed on its line");
            }
            match self.bump() {
                None => return self.err("a string is not closed on its line"),
                Some('"') => return Ok(out),
                Some('\\') => out.push(self.escape()?),
                Some(c) => out.push(c),
            }
        }
    }

    /// A literal string, after its opening quote.
    fn literal_string(&mut self) -> Result<String, Error> {
        let mut out = String::new();
        loop {
            if matches!(self.peek(), None | Some('\n')) {
                return self.err("a string is not closed on its line");
            }
            match self.bump() {
                None => return self.err("a string is not closed on its line"),
                Some('\'') => return Ok(out),
                Some(c) => out.push(c),
            }
        }
    }

    /// The line end that directly follows a multi-line string's opening quotes is not part of it.
    fn skip_first_line_end(&mut self) {
        if self.looking_at("\r\n") {
            self.at += 1;
        }
        if self.peek() == Some('\n') {
            self.bump();
        }
    }

    /// The closing quotes of a multi-line string: three, after up to two that are its text.
    fn close_multiline(&mut self, quote: char, out: &mut String) {
        let mut run = 0;
        while run < 5 && self.peek_at(run) == Some(quote) {
            run += 1;
        }
        for _ in 3..run {
            out.push(quote);
        }
        self.at += run;
    }

    fn multiline_basic_string(&mut self) -> Result<String, Error> {
        self.skip_first_line_end();
        let mut out = String::new();
        loop {
            if self.looking_at("\"\"\"") {
                self.close_multiline('"', &mut out);
                return Ok(out);
            }
            match self.bump() {
                None => return self.err("a multi-line string is not closed"),
                Some('\\') => {
                    // A backslash at a line's end joins the next line, dropping its indent.
                    let mut ahead = 0;
                    while matches!(self.peek_at(ahead), Some(' ') | Some('\t') | Some('\r')) {
                        ahead += 1;
                    }
                    if self.peek_at(ahead) == Some('\n') {
                        while matches!(self.peek(), Some(' ') | Some('\t') | Some('\r') | Some('\n')) {
                            self.bump();
                        }
                    } else {
                        out.push(self.escape()?);
                    }
                }
                Some(c) => out.push(c),
            }
        }
    }

    fn multiline_literal_string(&mut self) -> Result<String, Error> {
        self.skip_first_line_end();
        let mut out = String::new();
        loop {
            if self.looking_at("'''") {
                self.close_multiline('\'', &mut out);
                return Ok(out);
            }
            match self.bump() {
                None => return self.err("a multi-line string is not closed"),
                Some(c) => out.push(c),
            }
        }
    }

    /// The character an escape names, after its backslash.
    fn escape(&mut self) -> Result<char, Error> {
        let digits = match self.bump() {
            Some('b') => return Ok('\u{8}'),
            Some('t') => return Ok('\t'),
            Some('n') => return Ok('\n'),
            Some('f') => return Ok('\u{c}'),
            Some('r') => return Ok('\r'),
            Some('"') => return Ok('"'),
            Some('\\') => return Ok('\\'),
            Some('u') => 4,
            Some('U') => 8,
            Some(c) => return self.err(format!("\\{c} is not an escape")),
            None => return self.err("a string is not closed"),
        };
        let mut code = 0u32;
        for _ in 0..digits {
            match self.bump().and_then(|c| c.to_digit(16)) {
                Some(d) => code = code * 16 + d,
                None => return self.err("a \\u escape needs hex digits"),
            }
        }
        match char::from_u32(code) {
            Some(c) => Ok(c),
            None => self.err(format!("\\u{code:x} is not a character")),
        }
    }
}

/// Open the table a header names: a table header, or, with `array`, an array-of-tables header.
fn header(root: &mut Table, made: &mut Vec<(Vec<String>, Made)>, path: &[String], array: bool) -> Result<(), String> {
    let name = path.join(".");
    let (last, parents) = path.split_last().expect("a key has at least one part");
    let mut table = root;
    let mut at: Vec<String> = Vec::new();
    for part in parents {
        at.push(part.clone());
        if !table.contains_key(part) {
            table.insert(part, Value::Table(Table::new()));
            made.push((at.clone(), Made::Implicit));
        }
        table = match table.get_mut(part) {
            Some(Value::Table(t)) => t,
            Some(Value::Array(a)) => match a.last_mut() {
                Some(Value::Table(t)) => t,
                _ => return Err(format!("[{name}]: {part} is not a table")),
            },
            _ => return Err(format!("[{name}]: {part} is not a table")),
        };
    }
    if array {
        match table.get_mut(last) {
            None => table.insert(last, Value::Array(vec![Value::Table(Table::new())])),
            Some(Value::Array(a)) if a.iter().all(|v| matches!(v, Value::Table(_))) && !a.is_empty() => {
                a.push(Value::Table(Table::new()));
            }
            Some(_) => return Err(format!("[[{name}]]: {last} is not an array of tables")),
        }
        // A new element: the tables under the old one may be named again under this one.
        made.retain(|(p, _)| !(p.len() > path.len() && p.starts_with(path)));
        return Ok(());
    }
    match table.get(last) {
        None => {
            table.insert(last, Value::Table(Table::new()));
            made.push((path.to_vec(), Made::Header));
            Ok(())
        }
        Some(Value::Table(_)) => match made.iter_mut().find(|(p, _)| p == path) {
            Some((_, how @ Made::Implicit)) => {
                *how = Made::Header;
                Ok(())
            }
            _ => Err(format!("the table [{name}] is defined twice")),
        },
        Some(_) => Err(format!("[{name}]: {last} is not a table")),
    }
}


/// The table at `path` under `root`; an array of tables on the way stands for its last element.
fn walk<'a>(root: &'a mut Table, path: &[String]) -> Option<&'a mut Table> {
    let mut table = root;
    for part in path {
        table = match table.get_mut(part)? {
            Value::Table(t) => t,
            Value::Array(a) => match a.last_mut()? {
                Value::Table(t) => t,
                _ => return None,
            },
            _ => return None,
        };
    }
    Some(table)
}

/// Put `value` at the (possibly dotted) `key` of `table`, whose path in the document is `prefix`.
fn assign(
    table: &mut Table, key: &[String], value: Value, prefix: &mut Vec<String>, made: &mut Vec<(Vec<String>, Made)>,
) -> Result<(), String> {
    let (last, parents) = key.split_last().expect("a key has at least one part");
    let mut table = table;
    for part in parents {
        prefix.push(part.clone());
        if !table.contains_key(part) {
            table.insert(part, Value::Table(Table::new()));
            made.push((prefix.clone(), Made::Dotted));
        } else if !made.iter().any(|(p, how)| p == prefix && *how == Made::Dotted) {
            // A table a header or a value made is closed to dotted keys from elsewhere,
            // except the table this key/value pair is in.
            if !matches!(table.get(part), Some(Value::Table(_)))
                || made.iter().any(|(p, how)| p == prefix && *how == Made::Header)
            {
                return Err(format!("the key {} reaches into {part}, which is already defined", key.join(".")));
            }
        }
        table = match table.get_mut(part) {
            Some(Value::Table(t)) => t,
            _ => return Err(format!("the key {}: {part} is not a table", key.join("."))),
        };
    }
    if table.contains_key(last) {
        return Err(format!("the key {} is defined twice", key.join(".")));
    }
    table.insert(last, value);
    Ok(())
}

fn is_date(text: &str) -> bool {
    let b = text.as_bytes();
    b.len() >= 10
        && b[..4].iter().all(u8::is_ascii_digit)
        && b[4] == b'-'
        && b[5..7].iter().all(u8::is_ascii_digit)
        && b[7] == b'-'
        && b[8..10].iter().all(u8::is_ascii_digit)
}

fn is_time(text: &str) -> bool {
    let b = text.as_bytes();
    b.len() >= 8
        && b[..2].iter().all(u8::is_ascii_digit)
        && b[2] == b':'
        && b[3..5].iter().all(u8::is_ascii_digit)
        && b[5] == b':'
}

/// An integer (decimal, or hex, octal or binary by its prefix) or a float; underscores may sit
/// between digits.
fn number(text: &str) -> Option<Value> {
    let ok_underscores = |s: &str| {
        !s.starts_with('_') && !s.ends_with('_') && !s.contains("__") && !s.is_empty()
    };
    for (prefix, radix) in [("0x", 16), ("0o", 8), ("0b", 2)] {
        if let Some(digits) = text.strip_prefix(prefix) {
            if !ok_underscores(digits) {
                return None;
            }
            let digits: String = digits.chars().filter(|c| *c != '_').collect();
            return i128::from_str_radix(&digits, radix).ok().map(Value::Integer);
        }
    }
    let (sign, body) = match text.as_bytes().first()? {
        b'+' => ("", &text[1..]),
        b'-' => ("-", &text[1..]),
        _ => ("", text),
    };
    if !ok_underscores(body) || !body.as_bytes()[0].is_ascii_digit() {
        return None;
    }
    let plain: String = body.chars().filter(|c| *c != '_').collect();
    if plain.bytes().all(|c| c.is_ascii_digit()) {
        if plain.len() > 1 && plain.starts_with('0') {
            return None;
        }
        return format!("{sign}{plain}").parse::<i128>().ok().map(Value::Integer);
    }
    if plain.bytes().all(|c| c.is_ascii_digit() || matches!(c, b'.' | b'e' | b'E' | b'+' | b'-'))
        && !plain.ends_with('.')
        && !plain.contains(".e")
        && !plain.contains(".E")
    {
        return format!("{sign}{plain}").parse::<f64>().ok().map(Value::Float);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc(text: &str) -> Table {
        parse(text).unwrap_or_else(|e| panic!("{e}"))
    }

    #[test]
    fn keys_values_and_comments() {
        let t = doc("# a comment\nname = \"9401\"   # trailing\nsize = 128\nhex = 0x7D0000\nneg = -3\n\
                     on = true\noff = false\nrate = 1.5\nbig = 1_000_000\n");
        assert_eq!(t.get("name").and_then(Value::as_str), Some("9401"));
        assert_eq!(t.get("size").and_then(Value::as_integer), Some(128));
        assert_eq!(t.get("hex").and_then(Value::as_integer), Some(0x7D0000));
        assert_eq!(t.get("neg").and_then(Value::as_integer), Some(-3));
        assert_eq!(t.get("on").and_then(Value::as_bool), Some(true));
        assert_eq!(t.get("off").and_then(Value::as_bool), Some(false));
        assert_eq!(t.get("rate").and_then(Value::as_float), Some(1.5));
        assert_eq!(t.get("big").and_then(Value::as_integer), Some(1_000_000));
        let wide = doc("at = 0x8000000000000001\n");
        assert_eq!(wide.get("at").and_then(Value::as_u64), Some(0x8000_0000_0000_0001));
        assert_eq!(wide.get("at").and_then(Value::as_integer), None);
        assert_eq!(t.keys().collect::<Vec<_>>(), ["name", "size", "hex", "neg", "on", "off", "rate", "big"]);
    }

    #[test]
    fn tables_keep_the_documents_order_and_quoted_keys_keep_their_dots() {
        let t = doc("[roles.\"sp.mailbox.send\"]\nkind = \"site\"\n\n[roles.\"io_vpd.entry_read\"]\nkind = \"site\"\n\
                     [image.load_source]\nstatic_directory_page = 0x10E8\nlinked_code_segments = [0xC1, 0xCA]\n");
        let roles = t.table("roles").unwrap();
        assert_eq!(roles.keys().collect::<Vec<_>>(), ["sp.mailbox.send", "io_vpd.entry_read"]);
        let ls = t.table("image").unwrap().table("load_source").unwrap();
        assert_eq!(ls.keys().collect::<Vec<_>>(), ["static_directory_page", "linked_code_segments"]);
        assert_eq!(ls.get("linked_code_segments").unwrap().as_array().unwrap(), [Value::Integer(0xC1), Value::Integer(0xCA)]);
    }

    #[test]
    fn a_header_after_its_sub_table_fills_the_table_the_sub_table_made() {
        let t = doc("[image.layout]\nload_table_pointer = 0x4020\n[image]\nentry = 0\n");
        let image = t.table("image").unwrap();
        assert_eq!(image.get("entry").and_then(Value::as_integer), Some(0));
        assert_eq!(image.table("layout").unwrap().get("load_table_pointer").and_then(Value::as_integer), Some(0x4020));
    }

    #[test]
    fn arrays_of_tables_and_tables_under_their_last_element() {
        let t = doc("[[topology.unit]]\nkey = \"a\"\n[topology.unit.vpd]\nserial = \"1\"\n\
                     [[topology.unit]]\nkey = \"b\"\n[topology.unit.vpd]\nserial = \"2\"\n");
        let units = t.table("topology").unwrap().get("unit").unwrap().as_array().unwrap();
        assert_eq!(units.len(), 2);
        let serial = |i: usize| units[i].as_table().unwrap().table("vpd").unwrap().get("serial").unwrap().as_str();
        assert_eq!((serial(0), serial(1)), (Some("1"), Some("2")));
    }

    #[test]
    fn arrays_span_lines_and_take_a_trailing_comma() {
        let t = doc("words = [\n  \"*\",   # a wildcard\n  \"e8630290\",\n]\nnested = [[1, 2], [3]]\nempty = []\n");
        assert_eq!(t.get("words").unwrap().as_array().unwrap().len(), 2);
        assert_eq!(
            t.get("nested").unwrap(),
            &Value::Array(vec![
                Value::Array(vec![Value::Integer(1), Value::Integer(2)]),
                Value::Array(vec![Value::Integer(3)])
            ])
        );
        assert_eq!(t.get("empty").unwrap().as_array().unwrap().len(), 0);
    }

    #[test]
    fn strings_of_every_kind() {
        let t = doc("a = \"tab\\there \\u00e9 \\\"q\\\"\"\nb = 'C:\\path'\nc = \"\"\"\nfirst\nsecond \\\n   joined\"\"\"\n\
                     d = '''\nraw \\n\n'''\ne = \"\"\n");
        assert_eq!(t.get("a").unwrap().as_str(), Some("tab\there \u{e9} \"q\""));
        assert_eq!(t.get("b").unwrap().as_str(), Some("C:\\path"));
        assert_eq!(t.get("c").unwrap().as_str(), Some("first\nsecond joined"));
        assert_eq!(t.get("d").unwrap().as_str(), Some("raw \\n\n"));
        assert_eq!(t.get("e").unwrap().as_str(), Some(""));
    }

    #[test]
    fn inline_tables_and_dotted_keys() {
        let t = doc("point = { x = 1, y.z = 2 }\na.b.c = 3\na.b.d = 4\n");
        let p = t.table("point").unwrap();
        assert_eq!(p.get("x").and_then(Value::as_integer), Some(1));
        assert_eq!(p.table("y").unwrap().get("z").and_then(Value::as_integer), Some(2));
        let b = t.table("a").unwrap().table("b").unwrap();
        assert_eq!((b.get("c").unwrap().as_integer(), b.get("d").unwrap().as_integer()), (Some(3), Some(4)));
    }

    #[test]
    fn dates_and_times_are_kept_as_written() {
        let t = doc("day = 2000-01-02\nat = 2000-01-02T03:04:05Z\nspaced = 2000-01-02 03:04:05\ntime = 03:04:05\n");
        assert_eq!(t.get("day").unwrap(), &Value::Datetime("2000-01-02".into()));
        assert_eq!(t.get("at").unwrap(), &Value::Datetime("2000-01-02T03:04:05Z".into()));
        assert_eq!(t.get("spaced").unwrap(), &Value::Datetime("2000-01-02 03:04:05".into()));
        assert_eq!(t.get("time").unwrap(), &Value::Datetime("03:04:05".into()));
    }

    #[test]
    fn what_is_refused_and_where() {
        for (text, line, part) in [
            ("a = 1\na = 2\n", 2, "defined twice"),
            ("[t]\nx = 1\n[t]\ny = 2\n", 3, "defined twice"),
            ("a = \n", 1, "expected a value"),
            ("a = 1 b = 2\n", 1, "end of the line"),
            ("a = \"open\n", 1, "not closed"),
            ("a = 1\n\n[t]\n[t]\n", 4, "defined twice"),
            ("a = \"\"\"x\"\"\"\"\"\nb = 1\nb = 2\n", 3, "defined twice"),
            ("a = [1, 2\n", 2, "expected , or ]"),
            ("= 1\n", 1, "expected a key"),
            ("a = 01\n", 1, "not a value"),
            ("a = maybe\n", 1, "not a value"),
            ("a = 1\n[a]\n", 2, "not a table"),
            ("[a\nb = 1\n", 1, "expected ]"),
        ] {
            let e = parse(text).expect_err(text);
            assert!(e.message.contains(part), "{text:?}: {e}");
            assert_eq!(e.line, line, "{text:?}: {e}");
        }
    }

    #[test]
    fn nesting_past_the_limit_is_refused() {
        let n = DEPTH_MAX;
        let arrays = |n: usize| format!("a = {}{}\n", "[".repeat(n), "]".repeat(n));
        let tables = |n: usize| format!("a = {}1{}\n", "{ a = ".repeat(n), " }".repeat(n));
        let path = |n: usize| vec!["a"; n].join(".");
        for (what, good, bad) in [
            ("arrays", arrays(n), arrays(n + 1)),
            ("inline tables", tables(n), tables(n + 1)),
            ("a header", format!("[{}]\n", path(n)), format!("[{}]\n", path(n + 1))),
            ("an array of tables", format!("[[{}]]\n", path(n)), format!("[[{}]]\n", path(n + 1))),
            ("a dotted key", format!("{} = 1\n", path(n + 1)), format!("{} = 1\n", path(n + 2))),
            ("a header and arrays", format!("[t]\n{}", arrays(n - 1)), format!("[t]\n{}", arrays(n))),
            ("dots in an inline table", format!("a = {{ {} = 1 }}\n", path(n)), format!("a = {{ {} = 1 }}\n", path(n + 1))),
        ] {
            assert!(parse(&good).is_ok(), "{what}: {:?}", parse(&good));
            let e = parse(&bad).expect_err(what);
            assert_eq!(e.message, "nested more than 64 deep", "{what}");
        }
        // Side by side is not deeper, and a header starts again from the top.
        doc(&format!("{0}b{0}[t]\n[u]\n{1}", arrays(n), arrays(n - 1)));
        // What used to overflow the stack.
        for open in ["[", "{ a = "] {
            assert!(parse(&format!("a = {}", open.repeat(300_000))).is_err());
        }
        assert!(parse(&format!("{} = 1\n", path(300_000))).is_err());
    }
}
