//! Reading Rust source for the guards over it (`tests/host_seam.rs`,
//! `tests/layering.rs`): what is code, string or comment, and what is product
//! code. An item under `#[cfg(test)]`, or under a `cfg` that names `test` or
//! the `test-support` feature (and is not a `not(...)`), is test code, and so
//! is a file declared as a test module (`#[cfg(test)] mod tests;`).

// Each test binary that includes this uses its own part of it.
#![allow(dead_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum K {
    Code,
    Str,
    Comment,
}

/// One kind per byte: code, inside a string or char literal (its quotes
/// included), or inside a comment.
fn lex(s: &str) -> Vec<K> {
    let b = s.as_bytes();
    let mut k = vec![K::Code; b.len()];
    let ident = |c: u8| c.is_ascii_alphanumeric() || c == b'_';
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if c == b'/' && b.get(i + 1) == Some(&b'/') {
            while i < b.len() && b[i] != b'\n' {
                k[i] = K::Comment;
                i += 1;
            }
        } else if c == b'/' && b.get(i + 1) == Some(&b'*') {
            let mut depth = 0;
            while i < b.len() {
                if b[i] == b'/' && b.get(i + 1) == Some(&b'*') {
                    depth += 1;
                    k[i] = K::Comment;
                    k[i + 1] = K::Comment;
                    i += 2;
                } else if b[i] == b'*' && b.get(i + 1) == Some(&b'/') {
                    depth -= 1;
                    k[i] = K::Comment;
                    k[i + 1] = K::Comment;
                    i += 2;
                    if depth == 0 {
                        break;
                    }
                } else {
                    k[i] = K::Comment;
                    i += 1;
                }
            }
        } else if c == b'r' && (i == 0 || !ident(b[i - 1])) && matches!(b.get(i + 1), Some(b'"') | Some(b'#')) {
            // r"…" or r#"…"#
            let mut j = i + 1;
            while b.get(j) == Some(&b'#') {
                j += 1;
            }
            if b.get(j) != Some(&b'"') {
                i += 1;
                continue;
            }
            let hashes = j - i - 1;
            let mut end = j + 1;
            loop {
                if end >= b.len() {
                    break;
                }
                if b[end] == b'"' && b[end + 1..].iter().take(hashes).filter(|&&h| h == b'#').count() == hashes {
                    end += 1 + hashes;
                    break;
                }
                end += 1;
            }
            for x in &mut k[i..end.min(b.len())] {
                *x = K::Str;
            }
            i = end;
        } else if c == b'"' {
            let start = i;
            i += 1;
            while i < b.len() && b[i] != b'"' {
                i += if b[i] == b'\\' { 2 } else { 1 };
            }
            i += 1;
            for x in &mut k[start..i.min(b.len())] {
                *x = K::Str;
            }
        } else if c == b'\'' {
            // a char literal, or a lifetime / label
            let start = i;
            if b.get(i + 1) == Some(&b'\\') {
                let mut j = i + 2;
                while j < b.len() && b[j] != b'\'' {
                    j += 1;
                }
                for x in &mut k[start..(j + 1).min(b.len())] {
                    *x = K::Str;
                }
                i = j + 1;
            } else {
                let ch = s[i + 1..].chars().next().map(char::len_utf8).unwrap_or(1);
                if b.get(i + 1 + ch) == Some(&b'\'') {
                    for x in &mut k[start..i + 2 + ch] {
                        *x = K::Str;
                    }
                    i += 2 + ch;
                } else {
                    i += 1;
                }
            }
        } else {
            i += 1;
        }
    }
    k
}

/// One source file, read for the guard.
pub struct Src {
    pub text: String,
    pub kind: Vec<K>,
    /// Whether each byte is product code (not under a test `cfg`).
    pub product: Vec<bool>,
    /// `mod x;` declared under a test `cfg`.
    pub test_mods: Vec<String>,
}

impl Src {
    pub fn new(text: String) -> Src {
        let kind = lex(&text);
        let mut s = Src { product: vec![true; text.len()], kind, text, test_mods: Vec::new() };
        s.mark_tests();
        s
    }

    pub fn code(&self, i: usize) -> bool {
        self.kind[i] == K::Code
    }

    /// Code with every literal and comment blanked to spaces, byte offsets
    /// kept (a blanked character becomes as many spaces as it had bytes).
    pub fn skeleton(&self) -> String {
        let mut out = String::with_capacity(self.text.len());
        for (i, c) in self.text.char_indices() {
            if self.kind[i] == K::Code || c == '\n' {
                out.push(c);
            } else {
                out.extend(std::iter::repeat_n(' ', c.len_utf8()));
            }
        }
        out
    }

    /// Every string literal in product code: its byte range and its text,
    /// quotes and prefixes dropped.
    pub fn literals(&self) -> Vec<(usize, usize, &str)> {
        let mut out = Vec::new();
        let mut i = 0;
        let b = self.text.as_bytes();
        while i < b.len() {
            if self.kind[i] == K::Str && (i == 0 || self.kind[i - 1] != K::Str) {
                let mut j = i;
                while j < b.len() && self.kind[j] == K::Str {
                    j += 1;
                }
                let raw = &self.text[i..j];
                if let (Some(open), Some(close)) = (raw.find('"'), raw.rfind('"')) {
                    if close > open && self.product[i] {
                        out.push((i, j, &raw[open + 1..close]));
                    }
                }
                i = j;
            } else {
                i += 1;
            }
        }
        out
    }

    /// The source with comments, literals and test items blanked: what a
    /// guard that reads names reads.
    pub fn product_code(&self) -> String {
        self.skeleton()
            .char_indices()
            .map(|(i, c)| if self.product[i] || c == '\n' { c } else { ' ' })
            .collect()
    }

    /// Mark each item under a test `cfg` as not product, and note the test
    /// modules declared out of line.
    fn mark_tests(&mut self) {
        let sk = self.skeleton();
        let b = sk.as_bytes();
        // `#![cfg(test)]` at the top: the whole file.
        if let Some(at) = sk.find("#![cfg(") {
            if sk[..at].trim().is_empty() && test_cfg(&self.text, at + 2) {
                self.product.iter_mut().for_each(|p| *p = false);
                return;
            }
        }
        let mut from = 0;
        while let Some(i) = sk[from..].find("#[cfg") {
            let at = from + i;
            from = at + 1;
            if !test_cfg(&self.text, at + 1) {
                continue;
            }
            let Some(end) = item_end(b, at) else { continue };
            let item = &sk[at..end];
            if let Some(name) = out_of_line_mod(item) {
                self.test_mods.push(name);
            }
            for p in &mut self.product[at..end] {
                *p = false;
            }
            from = end;
        }
    }
}

/// Whether the attribute at `at` (pointing at its `[`) is a `cfg` that holds
/// for tests only: it names `test` or the `test-support` feature, and is not
/// a `not(...)`.
fn test_cfg(text: &str, at: usize) -> bool {
    let rest = &text[at..];
    let Some(close) = matching(rest.as_bytes(), 0, b'[', b']') else { return false };
    let attr = &rest[..close];
    let pred = attr.trim_start_matches('[').trim_start();
    if !pred.starts_with("cfg") || pred.starts_with("cfg_attr") {
        return false;
    }
    if pred.contains("not(") {
        return false;
    }
    let words = pred.split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '-'));
    let named = words.clone().any(|w| w == "test");
    named || pred.contains("\"test-support\"")
}

/// The index of the bracket closing the one at `open`.
pub fn matching(b: &[u8], open: usize, l: u8, r: u8) -> Option<usize> {
    let mut depth = 0i32;
    for (j, &c) in b.iter().enumerate().skip(open) {
        if c == l {
            depth += 1;
        } else if c == r {
            depth -= 1;
            if depth == 0 {
                return Some(j);
            }
        }
    }
    None
}

/// Where the item that an attribute at `at` (its `#`) belongs to ends: past
/// its block, or past its `;`. A field, variant, match arm or expression also
/// ends past its `,`, or before the bracket that closes what holds it, so the
/// product code after it is not taken for test code. Read on the skeleton, so
/// braces in strings and comments are gone.
fn item_end(b: &[u8], at: usize) -> Option<usize> {
    let mut j = matching(b, at + 1, b'[', b']')? + 1;
    let commas = !has_own_commas(&b[j..]);
    let (mut paren, mut square) = (0i32, 0i32);
    while j < b.len() {
        match b[j] {
            b'(' => paren += 1,
            b'[' => square += 1,
            b')' | b']' | b'}' if paren == 0 && square == 0 => return Some(j),
            b')' => paren -= 1,
            b']' => square -= 1,
            b';' if paren == 0 && square == 0 => return Some(j + 1),
            b',' if commas && paren == 0 && square == 0 => return Some(j + 1),
            b'{' if paren == 0 && square == 0 => {
                let close = matching(b, j, b'{', b'}')?;
                let mut k = close + 1;
                while k < b.len() && (b[k] == b' ' || b[k] == b'\t') {
                    k += 1;
                }
                return Some(if matches!(b.get(k), Some(b';' | b',')) { k + 1 } else { close + 1 });
            }
            _ => {}
        }
        j += 1;
    }
    None
}

/// Whether what follows an attribute opens with a word after which a `,` can
/// stand outside every bracket (generics, a `where` clause, a type).
fn has_own_commas(rest: &[u8]) -> bool {
    let mut rest = std::str::from_utf8(rest).unwrap_or("").trim_start();
    // Further attributes, and the visibility.
    while rest.starts_with("#[") {
        let Some(close) = matching(rest.as_bytes(), 1, b'[', b']') else { return false };
        rest = rest[close + 1..].trim_start();
    }
    if let Some(after) = rest.strip_prefix("pub") {
        let after = after.trim_start();
        rest = match after.strip_prefix('(').and_then(|a| a.split_once(')')) {
            Some((_, tail)) => tail.trim_start(),
            None => after,
        };
    }
    let word: String = rest.chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
    ["fn", "impl", "struct", "enum", "union", "trait", "type", "static", "const", "let", "unsafe", "async", "extern"].contains(&word.as_str())
}

/// `mod name;` (any visibility) in an item: its name.
fn out_of_line_mod(item: &str) -> Option<String> {
    let after_attr = item[item.find(']')? + 1..].trim();
    let t = after_attr.trim_start_matches("pub(crate) ").trim_start_matches("pub ");
    let t = t.strip_prefix("mod ")?;
    let name: String = t.chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
    t[name.len()..].trim_start().starts_with(';').then_some(name)
}

/// The directory a file's child modules live in.
fn child_dir(file: &Path) -> PathBuf {
    let stem = file.file_stem().unwrap().to_string_lossy();
    let parent = file.parent().unwrap();
    if matches!(&*stem, "lib" | "main" | "mod") {
        parent.to_path_buf()
    } else {
        parent.join(&*stem)
    }
}

/// The files and directories the sources declare as test modules: each file or
/// anything under one of these (`Path::starts_with`) is test code.
pub fn test_files(srcs: &BTreeMap<PathBuf, Src>) -> BTreeSet<PathBuf> {
    let mut out = BTreeSet::new();
    for (f, s) in srcs {
        for m in &s.test_mods {
            let dir = child_dir(f);
            out.insert(dir.join(format!("{m}.rs")));
            out.insert(dir.join(m));
        }
    }
    out
}
