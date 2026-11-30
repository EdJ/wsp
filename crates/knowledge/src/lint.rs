//! The lint over a set of knowledge files: the method's rules, each a named
//! finding (docs/knowledge-layers.md, "What lives in each cell").
//!
//! | finding | the file |
//! |---|---|
//! | `undated` | has no `date`, or one that is no date |
//! | `unversioned` | has no `version`, or one that is no whole number from 1 up |
//! | `no_summary` | has no `summary`, or one of more than two sentences |
//! | `duplicate_id` | has the id of a file before it in the same scope: one document per topic |
//! | `over_budget` | is `premises.md` over 600 words, or `routing.md` over 15 rows |
//! | `live_stored` | is a Layer 2 document on a topic its scope's card routes to live data |
//!
//! The first three hold for every file, Layer 1's two included. Files are of
//! one scope when their `scope` reads the same; ids are compared as slugs, so
//! `Ports` and `ports` are one topic. A file is `premises.md` or `routing.md`
//! by its name, wherever it lies.

use std::collections::{BTreeMap, BTreeSet};

use wsp_base::util::slugify;

use crate::doc::{sentences, Doc, Layer};
use crate::layer1::{words, Card, Source, CARD_ROWS, PREMISES, PREMISES_WORDS, ROUTING};

/// A file handed to [`lint`]: its path, as findings name it, and its text.
#[derive(Clone, Copy, Debug)]
pub struct File<'a> {
    pub path: &'a str,
    pub text: &'a str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Rule {
    Undated,
    Unversioned,
    NoSummary,
    DuplicateId,
    OverBudget,
    LiveStored,
}

impl Rule {
    pub const ALL: [Rule; 6] =
        [Rule::Undated, Rule::Unversioned, Rule::NoSummary, Rule::DuplicateId, Rule::OverBudget, Rule::LiveStored];

    /// The finding's name.
    pub fn name(self) -> &'static str {
        match self {
            Rule::Undated => "undated",
            Rule::Unversioned => "unversioned",
            Rule::NoSummary => "no_summary",
            Rule::DuplicateId => "duplicate_id",
            Rule::OverBudget => "over_budget",
            Rule::LiveStored => "live_stored",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Finding {
    pub rule: Rule,
    /// The file it is about.
    pub path: String,
    /// What is wrong, in a line.
    pub detail: String,
    /// How far over its budget the file is; `over_budget` alone has it.
    pub over: Option<usize>,
}

impl Finding {
    /// The finding's name (`undated`, …).
    pub fn name(&self) -> &'static str {
        self.rule.name()
    }

    /// `{"rule", "path", "detail"}`, and `"over"` on an `over_budget`.
    pub fn json(&self) -> serde_json::Value {
        let mut v = serde_json::json!({ "rule": self.name(), "path": self.path, "detail": self.detail });
        if let Some(over) = self.over {
            v["over"] = over.into();
        }
        v
    }
}

/// A path's last piece.
fn name_of(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

/// Every finding in `files`, in the files' order and, within a file, in
/// [`Rule::ALL`]'s.
pub fn lint(files: &[File]) -> Vec<Finding> {
    let docs: Vec<Doc> = files.iter().map(|f| Doc::parse(f.text)).collect();
    let scope_of = |d: &Doc| d.get("scope").unwrap_or_default().trim().to_string();

    // Per scope, the topics its routing card sends to live data: each live
    // row's kind of question, and the document it names where it names one.
    let mut live: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (_, d) in files.iter().zip(&docs).filter(|(f, _)| name_of(f.path) == ROUTING) {
        let topics = live.entry(scope_of(d)).or_default();
        for row in Card::parse(d.body()).rows.iter().filter(|r| r.is_live()) {
            topics.insert(slugify(&row.kind));
            if let Source::Doc(id) = row.source() {
                topics.insert(slugify(&id));
            }
        }
        topics.remove("");
    }

    let mut out = Vec::new();
    let mut first: BTreeMap<(String, String), &str> = BTreeMap::new();
    for (f, d) in files.iter().zip(&docs) {
        let mut find = |rule: Rule, detail: String, over: Option<usize>| {
            out.push(Finding { rule, path: f.path.to_string(), detail, over });
        };
        let said = |key: &str| d.get(key).map(|v| v.trim().to_string()).filter(|v| !v.is_empty());

        if d.date().is_none() {
            match said("date") {
                Some(v) => find(Rule::Undated, format!("`date: {v}` is not a date (2026-11-19)"), None),
                None => find(Rule::Undated, "no `date`".into(), None),
            }
        }
        if d.version().is_none() {
            match said("version") {
                Some(v) => find(Rule::Unversioned, format!("`version: {v}` is not a whole number from 1 up"), None),
                None => find(Rule::Unversioned, "no `version`".into(), None),
            }
        }
        match d.summary().map(|s| sentences(&s)) {
            None => find(Rule::NoSummary, "no `summary`".into(), None),
            Some(n) if n > 2 => find(Rule::NoSummary, format!("the `summary` is {n} sentences: two at most"), None),
            Some(_) => {}
        }

        let scope = scope_of(d);
        let id = d.id().map(|id| slugify(&id)).filter(|id| !id.is_empty());
        if let Some(id) = &id {
            match first.get(&(scope.clone(), id.clone())) {
                Some(other) => find(Rule::DuplicateId, format!("id `{id}` is {other}'s: one document per topic"), None),
                None => {
                    first.insert((scope.clone(), id.clone()), f.path);
                }
            }
        }

        let name = name_of(f.path);
        let budget = match name {
            PREMISES => Some((words(d.body()), PREMISES_WORDS, "words")),
            ROUTING => Some((Card::parse(d.body()).rows.len(), CARD_ROWS, "rows")),
            _ => None,
        };
        if let Some((have, may, what)) = budget.filter(|(have, may, _)| have > may) {
            let over = have - may;
            find(Rule::OverBudget, format!("{have} {what}, {over} over the {may} a scope's {name} holds"), Some(over));
        }

        let stored = name != PREMISES && name != ROUTING && d.layer() != Some(Layer::One);
        if let Some(id) = id.filter(|id| stored && live.get(&scope).is_some_and(|t| t.contains(id))) {
            find(
                Rule::LiveStored,
                format!("`{id}` is a topic the routing card sends to live data: live data is fetched, never stored"),
                None,
            );
        }
    }
    out
}
