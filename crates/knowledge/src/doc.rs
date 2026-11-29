//! A knowledge document: Markdown with front matter.
//!
//! ```text
//! ---
//! id: branch-naming
//! title: Branch naming
//! scope: shared:platform
//! layer: 2
//! date: 2026-11-19
//! version: 3
//! summary: Branches are named for their row. A branch with no row is deleted.
//! status: accepted
//! ---
//!
//! The body.
//! ```
//!
//! [`Doc::parse`] takes any text and [`Doc::render`] gives that text back, byte
//! for byte: a `Doc` keeps the front matter's lines as they were written, so a
//! key this crate does not know, a comment and a blank line all survive, and
//! [`Doc::set`] changes one line and no other. A text with no front matter (no
//! `---` first line, or no `---` line closing it) is a document with no keys
//! whose body is the whole text.
//!
//! A front-matter line is a field when it reads `key: value`, with the key at
//! the line's start. The value is the rest, trimmed, and may be quoted with `"`
//! (`\\`, `\"`, `\n` and `\r` escaped) or with `'` (`''` for a quote). Every
//! value is one line of text: this format has no lists. Any other line is kept
//! and read as nothing.

use crate::scope::Scope;

/// The keys this crate reads, in the order a new document is written with.
/// Any other key is kept and left alone.
pub const KEYS: [&str; 10] =
    ["id", "title", "scope", "layer", "date", "version", "summary", "status", "supersedes", "superseded_by"];

/// The layer a stored document is in. Layer 3 is live data, which is fetched
/// and never stored, so no document names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Layer {
    /// Instructions, always loaded (`1`).
    One,
    /// Knowledge, looked up (`2`).
    Two,
}

impl Layer {
    pub fn number(self) -> u8 {
        match self {
            Layer::One => 1,
            Layer::Two => 2,
        }
    }

    pub fn parse(s: &str) -> Option<Layer> {
        match s.trim() {
            "1" => Some(Layer::One),
            "2" => Some(Layer::Two),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Status {
    Draft,
    Accepted,
    Superseded,
}

impl Status {
    pub fn as_str(self) -> &'static str {
        match self {
            Status::Draft => "draft",
            Status::Accepted => "accepted",
            Status::Superseded => "superseded",
        }
    }

    pub fn parse(s: &str) -> Option<Status> {
        match s.trim() {
            "draft" => Some(Status::Draft),
            "accepted" => Some(Status::Accepted),
            "superseded" => Some(Status::Superseded),
            _ => None,
        }
    }
}

/// A document as it is written. `Doc::default()` is the empty text.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Doc {
    /// The lines between the two `---` lines, none holding a newline and none
    /// being `---`; `None` when the text has no front matter.
    head: Option<Vec<String>>,
    /// With front matter: what follows the closing `---`, so empty or starting
    /// with that line's newline. Without: the whole text.
    tail: String,
}

impl Doc {
    /// Reads any text. It never fails: what is not front matter is body.
    pub fn parse(text: &str) -> Doc {
        let whole = || Doc { head: None, tail: text.to_string() };
        let Some(rest) = text.strip_prefix("---\n") else { return whole() };
        let mut lines = Vec::new();
        let mut at = 0;
        loop {
            let end = rest[at..].find('\n').map(|i| at + i);
            let line = &rest[at..end.unwrap_or(rest.len())];
            if line == "---" {
                return Doc { head: Some(lines), tail: rest[at + 3..].to_string() };
            }
            let Some(end) = end else { return whole() };
            lines.push(line.to_string());
            at = end + 1;
        }
    }

    /// The document's text. `Doc::parse(t).render() == t` for every `t`, and
    /// `Doc::parse(&d.render()) == d` for every `d`.
    pub fn render(&self) -> String {
        let Some(lines) = &self.head else { return self.tail.clone() };
        let mut out = String::from("---\n");
        for line in lines {
            out.push_str(line);
            out.push('\n');
        }
        out.push_str("---");
        out.push_str(&self.tail);
        out
    }

    /// The value of the first field named `key`, unquoted; `Some("")` for a key
    /// written with no value.
    pub fn get(&self, key: &str) -> Option<String> {
        self.head.iter().flatten().find_map(|l| field(l).filter(|(k, _)| *k == key).map(|(_, v)| v))
    }

    /// Every field's key, in the order written.
    pub fn keys(&self) -> Vec<String> {
        self.head.iter().flatten().filter_map(|l| field(l).map(|(k, _)| k.to_string())).collect()
    }

    /// Writes `key: value` over the first field named `key`, or as a new last
    /// line, and touches no other line. A text with no front matter gains one,
    /// above what it held. False, with nothing written, when `key` cannot be a
    /// key: it is letters, digits, `_`, `-` and `.`, and starts with a letter,
    /// a digit or `_`.
    pub fn set(&mut self, key: &str, value: &str) -> bool {
        if !is_key(key) {
            return false;
        }
        let line = format!("{key}: {}", quote(value));
        if self.head.is_none() {
            self.tail.insert(0, '\n');
        }
        let lines = self.head.get_or_insert_with(Vec::new);
        match lines.iter().position(|l| field(l).is_some_and(|(k, _)| k == key)) {
            Some(i) => lines[i] = line,
            None => lines.push(line),
        }
        true
    }

    /// Removes every field named `key`. True when there was one.
    pub fn remove(&mut self, key: &str) -> bool {
        let Some(lines) = &mut self.head else { return false };
        let before = lines.len();
        lines.retain(|l| field(l).is_none_or(|(k, _)| k != key));
        lines.len() != before
    }

    /// The Markdown after the front matter.
    pub fn body(&self) -> &str {
        match self.head {
            Some(_) => self.tail.strip_prefix('\n').unwrap_or(""),
            None => &self.tail,
        }
    }

    /// Replaces the body. Without front matter the body is the whole text, so
    /// `body` is read as a document: a `body` that opens with front matter of
    /// its own brings it.
    pub fn set_body(&mut self, body: &str) {
        match self.head {
            Some(_) => self.tail = format!("\n{body}"),
            None => *self = Doc::parse(body),
        }
    }

    /// A field's value where it says something: trimmed, and not empty.
    fn text(&self, key: &str) -> Option<String> {
        self.get(key).map(|v| v.trim().to_string()).filter(|v| !v.is_empty())
    }

    /// The topic's slug: one document per topic, so it is unique in its scope.
    pub fn id(&self) -> Option<String> {
        self.text("id")
    }

    pub fn title(&self) -> Option<String> {
        self.text("title")
    }

    /// The scope, where `scope` is one ([`Scope`]'s text form).
    pub fn scope(&self) -> Option<Scope> {
        self.text("scope")?.parse().ok()
    }

    pub fn layer(&self) -> Option<Layer> {
        Layer::parse(&self.text("layer")?)
    }

    /// The date, where `date` is one: `2026-11-19` or `2026-11-19T08:30:00Z`.
    pub fn date(&self) -> Option<String> {
        self.text("date").filter(|d| is_date(d))
    }

    /// The version, where `version` is a whole number from 1 up.
    pub fn version(&self) -> Option<u64> {
        self.text("version")?.parse().ok().filter(|v| *v >= 1)
    }

    /// Raises the version by one, to 1 where the document had none, and gives
    /// the new one. A version only rises.
    pub fn bump(&mut self) -> u64 {
        let next = self.version().map_or(1, |v| v.saturating_add(1));
        self.set("version", &next.to_string());
        next
    }

    /// What a reader gets before the body: two sentences at most
    /// ([`sentences`]).
    pub fn summary(&self) -> Option<String> {
        self.text("summary")
    }

    pub fn status(&self) -> Option<Status> {
        Status::parse(&self.text("status")?)
    }

    /// The document this one replaces, as written.
    pub fn supersedes(&self) -> Option<String> {
        self.text("supersedes")
    }

    /// The document that replaced this one, as written.
    pub fn superseded_by(&self) -> Option<String> {
        self.text("superseded_by")
    }
}

/// True for text `set` takes as a key.
fn is_key(key: &str) -> bool {
    let ok = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.');
    key.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_') && key.chars().all(ok)
}

/// A front-matter line as `(key, value)`, where it is a field: a key, a colon,
/// and nothing or whitespace before the value.
fn field(line: &str) -> Option<(&str, String)> {
    let (key, value) = line.split_once(':')?;
    let key = key.trim_end();
    if !is_key(key) || !(value.is_empty() || value.starts_with(char::is_whitespace)) {
        return None;
    }
    Some((key, unquote(value.trim())))
}

/// A value as `set` writes it: bare where it reads back the same, quoted
/// otherwise.
fn quote(value: &str) -> String {
    let bare = !value.is_empty() && value == value.trim() && !value.starts_with(['"', '\'']) && !value.contains(['\n', '\r']);
    if bare {
        return value.to_string();
    }
    let mut out = String::from("\"");
    for c in value.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn unquote(value: &str) -> String {
    let inner = |q: char| value.strip_prefix(q).and_then(|v| v.strip_suffix(q)).filter(|_| value.len() >= 2);
    if let Some(v) = inner('"') {
        let mut out = String::new();
        let mut chars = v.chars();
        while let Some(c) = chars.next() {
            if c != '\\' {
                out.push(c);
                continue;
            }
            match chars.next() {
                Some('n') => out.push('\n'),
                Some('r') => out.push('\r'),
                Some(c @ ('\\' | '"')) => out.push(c),
                Some(c) => out.extend(['\\', c]),
                None => out.push('\\'),
            }
        }
        return out;
    }
    if let Some(v) = inner('\'') {
        return v.replace("''", "'");
    }
    value.to_string()
}

/// True for a calendar date, `2026-11-19`, alone or as the date of a UTC stamp
/// (`2026-11-19T08:30:00Z`).
fn is_date(s: &str) -> bool {
    let b = s.as_bytes();
    let digits = |r: std::ops::Range<usize>| b[r].iter().all(u8::is_ascii_digit);
    let num = |r: std::ops::Range<usize>| s[r].parse::<u32>().unwrap_or(0);
    if !(b.len() == 10 || b.len() == 20) || !s.is_ascii() {
        return false;
    }
    if !(digits(0..4) && b[4] == b'-' && digits(5..7) && b[7] == b'-' && digits(8..10)) {
        return false;
    }
    let (y, m, d) = (num(0..4), num(5..7), num(8..10));
    let leap = y % 4 == 0 && (y % 100 != 0 || y % 400 == 0);
    let days = match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => 28 + leap as u32,
        _ => return false,
    };
    if !(1..=days).contains(&d) {
        return false;
    }
    b.len() == 10
        || (b[10] == b'T'
            && digits(11..13)
            && b[13] == b':'
            && digits(14..16)
            && b[16] == b':'
            && digits(17..19)
            && b[19] == b'Z'
            && num(11..13) < 24
            && num(14..16) < 60
            && num(17..19) < 61)
}

/// How many sentences `s` holds. One ends at `.`, `?` or `!` followed by
/// whitespace and then anything but a lower-case letter, so `e.g. this` and
/// `1.5s` end none; text after the last end is one more.
pub fn sentences(s: &str) -> usize {
    let s = s.trim();
    let mut n = 0;
    let mut open = false;
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        open = true;
        if !matches!(c, '.' | '?' | '!') || !chars.peek().is_some_and(|c| c.is_whitespace()) {
            continue;
        }
        while chars.peek().is_some_and(|c| c.is_whitespace()) {
            chars.next();
        }
        if !chars.peek().is_some_and(|c| c.is_lowercase()) {
            n += 1;
            open = false;
        }
    }
    n + open as usize
}
