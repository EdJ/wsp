//! `wsp measure` core (wsp-778): a measure over a span of time is sampled into
//! a ledger as wsp runs, and read from the ledger, never waited out by a held
//! seat. Pure of the daemon and of the verbs: they call [`start`], [`beat`]
//! and [`stop`] (and [`mark`]) with a clock, a host and the installed commit.
//!
//! **Files**, all in one directory (the store's `measures/`, [`dir_of`]):
//! - `<name>.json`: the declaration ([`Measure`]): `{name, spans:[{name,for}] | for,
//!   split?, from, since?, reader, metrics:[…]}`. JSON, because the crate has no
//!   TOML reader and the metrics file is the same shape.
//! - `<name>.jsonl`: the ledger, append-only, one JSON object per line, `k` says
//!   which: `sample` `{from,to,secs,host,commit,metrics,examples}` (the interval
//!   [from, to) in epoch seconds, each metric's delta), `gap` `{from,to,secs,metrics}`
//!   (observed nothing; what the sources held for it is still counted, in
//!   `metrics`), `install` `{t,from,to}` (the commit changed), `backfill`
//!   `{t,since,reached}` (how far back the sources reached), `start`/`stop`
//!   `{t}`, `event` `{t,name}`.
//! - `<name>.cursors.json`: per source `{ino,first,offset}`, beside the ledger.
//!
//! **Metric** (one JSON object in the metrics file): `{name, source, stat, …}`.
//! `source` is `cycle.log`, `calls.jsonl`, `polls.jsonl` (a file and its
//! rotated `x.1.ext`) or `orders` (a snapshot, a gauge: `state`). A text source
//! takes `contains` (a substring; none matches every line); a `.jsonl` source
//! takes `kind` (the record's `k`: `call`, the default, or `tick`), `verb`, `role`
//! (calls), `child` (a sum of `children.<child>.n`, in the records of that kind)
//! and `value` (`wall_ms` | `cpu_ms`). `stat` is `count`,
//! `sum` or `dist` (count, sum, min, max and fixed buckets). `examples` (default
//! 3) is how many lines per sample are kept on the ledger line.
//!
//! **Coverage** is the sum of sampled intervals, not wall time. A silence longer
//! than 1.5 beats is a gap, written as its own line and never counted as quiet.
//! An install is attributed to the start of the sample that notices it.

use std::collections::BTreeMap;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use serde_json::{json, Map, Value};

use crate::util;

// ---- spans ---------------------------------------------------------------

/// `30s`, `90m`, `24h`, `7d`, `2w` in seconds.
pub fn parse_span(s: &str) -> Option<i64> {
    let s = s.trim();
    let (n, unit) = s.split_at(s.len().checked_sub(1)?);
    let n: i64 = n.parse().ok().filter(|n| *n > 0)?;
    let k = match unit {
        "s" => 1,
        "m" => 60,
        "h" => 3600,
        "d" => 86_400,
        "w" => 604_800,
        _ => return None,
    };
    Some(n * k)
}

/// The beat a span is sampled at: five minutes for a window of hours (up to a
/// day), hourly past that.
pub fn beat_for_secs(span: i64) -> i64 {
    if span <= 86_400 {
        300
    } else {
        3600
    }
}

/// A silence longer than this, in seconds, between two samples is a gap.
pub fn gap_after(beat: i64) -> i64 {
    beat * 3 / 2
}

// ---- declaration ----------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub struct Span {
    pub name: String,
    pub secs: i64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Stat {
    Count,
    Sum,
    Dist,
    Gauge,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Metric {
    pub name: String,
    pub source: String,
    pub stat: Stat,
    pub contains: Option<String>,
    pub verb: Option<String>,
    /// The record kind a `.jsonl` metric reads: `call` (default) or `tick`.
    pub kind: String,
    /// Sum `children.<child>.n` of each record instead of counting records.
    pub child: Option<String>,
    pub role: Option<String>,
    /// `wall_ms` or `cpu_ms`, for a sum or a distribution over calls.
    pub value: String,
    /// An `orders` gauge's state.
    pub state: Option<String>,
    pub examples: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Measure {
    pub name: String,
    /// One span, or several split at `split` (`install` or an event name).
    pub spans: Vec<Span>,
    pub split: Option<String>,
    /// The row or event it is taken from, as written.
    pub from: String,
    /// Epoch seconds records before which are not counted.
    pub since: i64,
    /// The row that reads the result.
    pub reader: String,
    pub metrics: Vec<Metric>,
}

fn sget<'a>(v: &'a Value, k: &str) -> Option<&'a str> {
    v.get(k).and_then(Value::as_str)
}

impl Metric {
    pub fn from_json(v: &Value) -> Result<Metric, String> {
        let name = sget(v, "name").ok_or("a metric has no name")?.to_string();
        let source = sget(v, "source").ok_or(format!("metric {name}: no source"))?.to_string();
        let stat = match sget(v, "stat").unwrap_or(if source == "orders" { "gauge" } else { "count" }) {
            "count" => Stat::Count,
            "sum" => Stat::Sum,
            "dist" => Stat::Dist,
            "gauge" => Stat::Gauge,
            o => return Err(format!("metric {name}: stat `{o}` is not count, sum, dist or gauge")),
        };
        if (source == "orders") != (stat == Stat::Gauge) {
            return Err(format!("metric {name}: `orders` is the one gauge source, and a gauge reads only it"));
        }
        let value = sget(v, "value").unwrap_or("wall_ms").to_string();
        if !["wall_ms", "cpu_ms"].contains(&value.as_str()) {
            return Err(format!("metric {name}: value `{value}` is not wall_ms or cpu_ms"));
        }
        let own = |k: &str| sget(v, k).map(str::to_string);
        Ok(Metric {
            name,
            source,
            stat,
            contains: own("contains"),
            verb: own("verb"),
            kind: sget(v, "kind").unwrap_or("call").to_string(),
            child: own("child"),
            role: own("role"),
            value,
            state: own("state"),
            examples: v.get("examples").and_then(Value::as_u64).unwrap_or(3) as usize,
        })
    }
}

impl Measure {
    /// Read a declaration. `created` is `since`'s default; a `from` that is a
    /// date or timestamp sets it (a backfill), else it is the row or event.
    pub fn from_json(v: &Value, created: i64) -> Result<Measure, String> {
        let name = sget(v, "name").ok_or("a measure has no name")?.to_string();
        valid_name(&name)?;
        let mut spans = Vec::new();
        if let Some(list) = v.get("spans").and_then(Value::as_array) {
            for (i, s) in list.iter().enumerate() {
                let f = sget(s, "for").ok_or("a span has no `for`")?;
                let secs = parse_span(f).ok_or(format!("span `{f}` is not like 1h, 24h, 7d"))?;
                spans.push(Span { name: sget(s, "name").map(str::to_string).unwrap_or(format!("span{}", i + 1)), secs });
            }
        } else if let Some(f) = sget(v, "for") {
            let secs = parse_span(f).ok_or(format!("span `{f}` is not like 1h, 24h, 7d"))?;
            spans.push(Span { name: "window".into(), secs });
        }
        if spans.is_empty() {
            return Err("a measure needs a span (`for`, or `spans`)".into());
        }
        let split = sget(v, "split").map(str::to_string);
        if spans.len() > 1 && split.is_none() {
            return Err("several spans need `split`: `install` or an event name".into());
        }
        let from = sget(v, "from").unwrap_or("").to_string();
        let dated = util::epoch_of(&from);
        let since = if dated > 0 && from.starts_with(|c: char| c.is_ascii_digit()) {
            dated
        } else {
            v.get("since").and_then(Value::as_i64).unwrap_or(created)
        };
        let metrics = v
            .get("metrics")
            .and_then(Value::as_array)
            .ok_or("a measure needs `metrics`")?
            .iter()
            .map(Metric::from_json)
            .collect::<Result<Vec<_>, _>>()?;
        if metrics.is_empty() {
            return Err("a measure needs at least one metric".into());
        }
        Ok(Measure { name, spans, split, from, since, reader: sget(v, "reader").unwrap_or("").to_string(), metrics })
    }

    /// The declaration as stored: `since` resolved, so a reload reads the same.
    pub fn to_json(&self, raw_metrics: &Value) -> Value {
        let spans: Vec<Value> = self.spans.iter().map(|s| json!({"name": s.name, "secs": s.secs, "for": format!("{}s", s.secs)})).collect();
        json!({"name": self.name, "spans": spans, "split": self.split, "from": self.from,
               "since": self.since, "reader": self.reader, "metrics": raw_metrics})
    }

    pub fn total_secs(&self) -> i64 {
        self.spans.iter().map(|s| s.secs).sum()
    }

    pub fn beat(&self) -> i64 {
        beat_for_secs(self.spans.iter().map(|s| s.secs).max().unwrap_or(0))
    }
}

fn valid_name(n: &str) -> Result<(), String> {
    let ok = !n.is_empty()
        && !n.starts_with('.')
        && n.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.');
    if ok {
        Ok(())
    } else {
        Err(format!("measure name `{n}`: letters, digits, `-`, `_`, `.`, not leading with `.`"))
    }
}

/// `<home>/measures`.
pub fn dir_of(home: &Path) -> PathBuf {
    home.join("measures")
}

pub fn decl_path(dir: &Path, name: &str) -> PathBuf {
    dir.join(format!("{name}.json"))
}
pub fn ledger_path(dir: &Path, name: &str) -> PathBuf {
    dir.join(format!("{name}.jsonl"))
}
pub fn cursors_path(dir: &Path, name: &str) -> PathBuf {
    dir.join(format!("{name}.cursors.json"))
}

/// Write the declaration. `raw_metrics` is the metrics file's array, kept as written.
pub fn save(dir: &Path, m: &Measure, raw_metrics: &Value) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    write_atomic(&decl_path(dir, &m.name), &serde_json::to_vec_pretty(&m.to_json(raw_metrics))?)
}

pub fn load(dir: &Path, name: &str) -> Result<Measure, String> {
    let text = std::fs::read_to_string(decl_path(dir, name)).map_err(|e| format!("measure {name}: {e}"))?;
    let v: Value = serde_json::from_str(&text).map_err(|e| format!("measure {name}: {e}"))?;
    Measure::from_json(&v, 0)
}

/// Every declared measure, by name.
pub fn names(dir: &Path) -> Vec<String> {
    let mut out: Vec<String> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.file_name().to_str().and_then(|n| n.strip_suffix(".json").map(str::to_string)))
        .filter(|n| !n.ends_with(".cursors"))
        .collect();
    out.sort();
    out
}

fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, path)
}

// ---- deltas ----------------------------------------------------------------

const BOUNDS: [f64; 9] = [1.0, 5.0, 10.0, 50.0, 100.0, 500.0, 1000.0, 5000.0, 10_000.0];

/// What one metric counted: over a sample, or merged over a ledger.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Delta {
    pub n: u64,
    pub sum: f64,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub buckets: [u64; 10],
    pub gauge: Option<u64>,
}

impl Delta {
    fn add(&mut self, x: f64) {
        self.n += 1;
        self.sum += x;
        self.min = Some(self.min.map_or(x, |m| m.min(x)));
        self.max = Some(self.max.map_or(x, |m| m.max(x)));
        let i = BOUNDS.iter().position(|b| x <= *b).unwrap_or(BOUNDS.len());
        self.buckets[i] += 1;
    }

    pub fn merge(&mut self, o: &Delta) {
        self.n += o.n;
        self.sum += o.sum;
        self.min = match (self.min, o.min) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        self.max = match (self.max, o.max) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (a, b) => a.or(b),
        };
        for i in 0..10 {
            self.buckets[i] += o.buckets[i];
        }
        if o.gauge.is_some() {
            self.gauge = o.gauge;
        }
    }

    /// The upper bound of the bucket holding quantile `q` (the max for the overflow).
    pub fn quantile(&self, q: f64) -> Option<f64> {
        let total: u64 = self.buckets.iter().sum();
        if total == 0 {
            return None;
        }
        let want = ((total as f64) * q).ceil().max(1.0) as u64;
        let mut seen = 0;
        for (i, c) in self.buckets.iter().enumerate() {
            seen += c;
            if seen >= want {
                return Some(BOUNDS.get(i).copied().unwrap_or(self.max.unwrap_or(0.0)));
            }
        }
        self.max
    }

    fn to_json(&self, stat: Stat) -> Value {
        match stat {
            Stat::Gauge => json!({"gauge": self.gauge.unwrap_or(0)}),
            Stat::Count => json!({"n": self.n}),
            Stat::Sum => json!({"n": self.n, "sum": self.sum}),
            Stat::Dist => json!({"n": self.n, "sum": self.sum, "min": self.min, "max": self.max, "b": self.buckets}),
        }
    }

    pub fn from_json(v: &Value) -> Delta {
        let mut d = Delta {
            n: v.get("n").and_then(Value::as_u64).unwrap_or(0),
            sum: v.get("sum").and_then(Value::as_f64).unwrap_or(0.0),
            min: v.get("min").and_then(Value::as_f64),
            max: v.get("max").and_then(Value::as_f64),
            gauge: v.get("gauge").and_then(Value::as_u64),
            ..Delta::default()
        };
        if let Some(b) = v.get("b").and_then(Value::as_array) {
            for (i, c) in b.iter().take(10).enumerate() {
                d.buckets[i] = c.as_u64().unwrap_or(0);
            }
        }
        d
    }
}

// ---- sources -----------------------------------------------------------------

/// Where a source had read to: the file's identity and a byte offset. A
/// rotation (the same inode now under the old name) or a truncation (shorter
/// than the offset, or a different first line) is told apart by the identity.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Cursor {
    pub set: bool,
    pub ino: u64,
    /// FNV-1a of the first line; 0 until it has a newline.
    pub first: u64,
    pub offset: u64,
    /// The rotated file as last seen, so a stale one is not read again.
    pub old_ino: u64,
    pub old_first: u64,
}

pub type Cursors = BTreeMap<String, Cursor>;

fn cursors_load(dir: &Path, name: &str) -> Cursors {
    let v: Value = std::fs::read_to_string(cursors_path(dir, name))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or(Value::Null);
    let mut out = Cursors::new();
    if let Some(o) = v.as_object() {
        for (k, c) in o {
            let u = |f: &str| c.get(f).and_then(Value::as_u64).unwrap_or(0);
            out.insert(k.clone(), Cursor { set: true, ino: u("ino"), first: u("first"), offset: u("offset"), old_ino: u("old_ino"), old_first: u("old_first") });
        }
    }
    out
}

fn cursors_save(dir: &Path, name: &str, c: &Cursors) -> std::io::Result<()> {
    let mut o = Map::new();
    for (k, c) in c.iter().filter(|(_, c)| c.set) {
        o.insert(k.clone(), json!({"ino": c.ino, "first": c.first, "offset": c.offset, "old_ino": c.old_ino, "old_first": c.old_first}));
    }
    write_atomic(&cursors_path(dir, name), &serde_json::to_vec(&Value::Object(o))?)
}

/// What a measure reads. A test scripts it; the daemon uses [`DirSources`].
pub trait Sources {
    /// The complete lines of `source` that `cursor` has not read, moving it.
    fn read(&self, source: &str, cursor: &mut Cursor) -> Vec<String>;
    /// Orders by state, as of now.
    fn orders(&self) -> BTreeMap<String, u64>;
}

/// Files in a directory (the state dir): `cycle.log`, `calls.jsonl` with its
/// `calls.1.jsonl`, and the like; orders as the caller counted them.
pub struct DirSources {
    pub dir: PathBuf,
    pub orders: BTreeMap<String, u64>,
}

fn fnv(b: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for x in b {
        h ^= *x as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h | 1
}

struct Ident {
    ino: u64,
    len: u64,
    first: u64,
}

fn ident(p: &Path) -> Option<Ident> {
    use std::os::unix::fs::MetadataExt;
    let m = std::fs::metadata(p).ok()?;
    let mut buf = vec![0u8; 4096];
    let n = std::fs::File::open(p).and_then(|mut f| f.read(&mut buf)).ok()?;
    let first = buf[..n].iter().position(|b| *b == b'\n').map_or(0, |i| fnv(&buf[..i]));
    Some(Ident { ino: m.ino(), len: m.len(), first })
}

/// Complete lines of `p` from `from`, and the bytes they took.
fn lines_from(p: &Path, from: u64) -> (Vec<String>, u64) {
    let Ok(mut f) = std::fs::File::open(p) else { return (vec![], 0) };
    if f.seek(SeekFrom::Start(from)).is_err() {
        return (vec![], 0);
    }
    let mut bytes = Vec::new();
    if f.read_to_end(&mut bytes).is_err() {
        return (vec![], 0);
    }
    let end = bytes.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1);
    let lines = String::from_utf8_lossy(&bytes[..end]).lines().map(str::to_string).collect();
    (lines, end as u64)
}

/// `calls.jsonl` -> `calls.1.jsonl`.
fn old_name(live: &str) -> String {
    match live.rsplit_once('.') {
        Some((a, b)) => format!("{a}.1.{b}"),
        None => format!("{live}.1"),
    }
}

impl Sources for DirSources {
    fn read(&self, source: &str, cur: &mut Cursor) -> Vec<String> {
        let live = self.dir.join(source);
        let old = self.dir.join(old_name(source));
        let (li, oi) = (ident(&live), ident(&old));
        // Nothing counted yet (offset 0, no first line to compare) matches any file.
        let same = |i: &Ident| cur.set && i.ino == cur.ino && (cur.first == 0 || i.first == cur.first);
        let mut out = Vec::new();
        let mut from = 0;
        match li.as_ref().filter(|l| same(l)) {
            // The file we were reading, grown; shorter than the offset is a truncation.
            Some(l) => from = if l.len < cur.offset { 0 } else { cur.offset },
            None => {
                // Rotated, replaced, or the first read: the old file's unread tail
                // if it is the one we were in, all of it if it is new to us, then
                // the new live file. An old file we already passed is not read again.
                if let Some(o) = &oi {
                    let seen = cur.set && o.ino == cur.old_ino && o.first == cur.old_first;
                    if same(o) {
                        out.extend(lines_from(&old, cur.offset.min(o.len)).0);
                    } else if !seen {
                        out.extend(lines_from(&old, 0).0);
                    }
                }
            }
        }
        let (old_ino, old_first) = oi.as_ref().map_or((0, 0), |o| (o.ino, o.first));
        match &li {
            Some(l) => {
                let (lines, n) = lines_from(&live, from);
                out.extend(lines);
                let first = ident(&live).map_or(l.first, |i| i.first);
                *cur = Cursor { set: true, ino: l.ino, first, offset: from + n, old_ino, old_first };
            }
            None => *cur = Cursor::default(),
        }
        out
    }

    fn orders(&self) -> BTreeMap<String, u64> {
        self.orders.clone()
    }
}

// ---- reading records ----------------------------------------------------------

enum Rec {
    Text(i64, String),
    Call(i64, Value),
}

impl Rec {
    fn t(&self) -> i64 {
        match self {
            Rec::Text(t, _) | Rec::Call(t, _) => *t,
        }
    }
}

fn parse(source: &str, line: &str) -> Option<Rec> {
    if source.ends_with(".jsonl") {
        let v: Value = serde_json::from_str(line).ok()?;
        Some(Rec::Call(util::epoch_of(sget(&v, "t").unwrap_or("")), v))
    } else {
        Some(Rec::Text(util::epoch_of(line.get(..20).unwrap_or("")), line.to_string()))
    }
}

fn v_child(r: &Rec, child: &str) -> u64 {
    match r {
        Rec::Call(_, v) => v.get("children").and_then(|c| c.get(child)).and_then(|c| c.get("n")).and_then(Value::as_u64).unwrap_or(0),
        _ => 0,
    }
}

fn cpu(v: &Value) -> f64 {
    ["user_ms", "sys_ms", "kids_user_ms", "kids_sys_ms"]
        .iter()
        .map(|k| v.get(*k).and_then(Value::as_f64).unwrap_or(0.0))
        .sum()
}

/// Apply one record to a metric: what it adds, and an example of it if kept.
fn apply(m: &Metric, r: &Rec, d: &mut Delta, ex: &mut Vec<Value>) {
    let (hit, x) = match r {
        Rec::Text(_, line) => (m.contains.as_deref().map_or(true, |s| line.contains(s)), 1.0),
        Rec::Call(_, v) => {
            let hit = sget(v, "k").unwrap_or("call") == m.kind
                && m.verb.as_deref().map_or(true, |s| sget(v, "verb") == Some(s))
                && m.role.as_deref().map_or(true, |s| sget(v, "role") == Some(s));
            let x = if m.value == "cpu_ms" { cpu(v) } else { v.get("wall_ms").and_then(Value::as_f64).unwrap_or(0.0) };
            (hit, x)
        }
    };
    if !hit {
        return;
    }
    if let Some(c) = &m.child {
        let n = v_child(r, c);
        if n == 0 {
            return;
        }
        d.n += n;
        return;
    }
    match m.stat {
        Stat::Count => d.n += 1,
        Stat::Sum => {
            d.n += 1;
            d.sum += x;
        }
        _ => d.add(x),
    }
    if ex.len() < m.examples {
        ex.push(match r {
            Rec::Text(t, line) => json!({"t": util::iso_at(*t), "line": line}),
            Rec::Call(t, v) => json!({"t": util::iso_at(*t), "verb": v.get("verb"), "seat": v.get("seat"),
                                      "exit": v.get("exit"), "wall_ms": v.get("wall_ms")}),
        });
    }
}

/// What the metrics make of `lines` per source: the same fold a sample runs,
/// so a full read of everything a source ever held is comparable to the ledger.
pub fn fold(m: &Measure, by_source: &BTreeMap<String, Vec<String>>, since: i64) -> BTreeMap<String, Delta> {
    fold_with(m, by_source, since, &mut BTreeMap::new(), &mut BTreeMap::new())
}

fn fold_with(
    m: &Measure,
    by_source: &BTreeMap<String, Vec<String>>,
    since: i64,
    examples: &mut BTreeMap<String, Vec<Value>>,
    reach: &mut BTreeMap<String, i64>,
) -> BTreeMap<String, Delta> {
    let mut out: BTreeMap<String, Delta> = m.metrics.iter().map(|x| (x.name.clone(), Delta::default())).collect();
    for (src, lines) in by_source {
        for line in lines {
            let Some(r) = parse(src, line) else { continue };
            if r.t() > 0 {
                let e = reach.entry(src.clone()).or_insert(r.t());
                *e = (*e).min(r.t());
                if r.t() < since {
                    continue;
                }
            }
            for x in m.metrics.iter().filter(|x| &x.source == src) {
                apply(x, &r, out.get_mut(&x.name).unwrap(), examples.entry(x.name.clone()).or_default());
            }
        }
    }
    out
}

// ---- the ledger -----------------------------------------------------------------

pub fn read_ledger(dir: &Path, name: &str) -> Vec<Value> {
    std::fs::read_to_string(ledger_path(dir, name))
        .map(|t| t.lines().filter_map(|l| serde_json::from_str(l).ok()).collect())
        .unwrap_or_default()
}

fn append(dir: &Path, name: &str, lines: &[Value]) -> std::io::Result<()> {
    let mut text = String::new();
    for l in lines {
        text.push_str(&l.to_string());
        text.push('\n');
    }
    let mut f = std::fs::OpenOptions::new().create(true).append(true).open(ledger_path(dir, name))?;
    f.write_all(text.as_bytes())
}

fn num(v: &Value, k: &str) -> i64 {
    v.get(k).and_then(Value::as_i64).unwrap_or(0)
}

/// The sum of the sampled intervals.
pub fn coverage(lines: &[Value]) -> i64 {
    lines.iter().filter(|l| sget(l, "k") == Some("sample")).map(|l| num(l, "secs")).sum()
}

#[derive(Debug, Clone, PartialEq)]
pub struct SpanSummary {
    pub name: String,
    pub wanted: i64,
    pub covered: i64,
    pub totals: BTreeMap<String, Delta>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Gap {
    pub from: i64,
    pub to: i64,
    pub secs: i64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Install {
    pub t: i64,
    pub from: String,
    pub to: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Summary {
    pub covered: i64,
    pub spans: Vec<SpanSummary>,
    pub gaps: Vec<Gap>,
    pub installs: Vec<Install>,
    pub starts: u32,
    pub stops: u32,
    pub totals: BTreeMap<String, Delta>,
    /// The latest examples, newest last: (metric, example).
    pub examples: Vec<(String, Value)>,
    pub backfill: Option<Value>,
    pub last_to: Option<i64>,
    pub commit: String,
    pub met: bool,
}

/// Read the ledger into coverage per span, gaps, installs and totals. A span
/// ends at the line that splits the measure (an install, or the named event);
/// what a line counts goes to the span it falls in, so before and after compare.
pub fn summarize(m: &Measure, lines: &[Value]) -> Summary {
    let stat = |name: &str| m.metrics.iter().find(|x| x.name == name).map_or(Stat::Count, |x| x.stat);
    let mut spans: Vec<SpanSummary> = m
        .spans
        .iter()
        .map(|s| SpanSummary { name: s.name.clone(), wanted: s.secs, covered: 0, totals: BTreeMap::new() })
        .collect();
    let mut s = Summary {
        covered: 0,
        spans: vec![],
        gaps: vec![],
        installs: vec![],
        starts: 0,
        stops: 0,
        totals: BTreeMap::new(),
        examples: vec![],
        backfill: None,
        last_to: None,
        commit: String::new(),
        met: false,
    };
    let mut at = 0usize;
    for l in lines {
        let k = sget(l, "k").unwrap_or("");
        let boundary = match (&m.split, k) {
            (Some(sp), "install") => sp == "install",
            (Some(sp), "event") => sget(l, "name") == Some(sp.as_str()),
            _ => false,
        };
        if boundary && at + 1 < spans.len() {
            at += 1;
        }
        let take = |s: &mut Summary, spans: &mut Vec<SpanSummary>| {
            if let Some(o) = l.get("metrics").and_then(Value::as_object) {
                for (n, d) in o {
                    let d = Delta::from_json(d);
                    s.totals.entry(n.clone()).or_default().merge(&d);
                    spans[at].totals.entry(n.clone()).or_default().merge(&d);
                }
            }
            if let Some(o) = l.get("examples").and_then(Value::as_object) {
                for (n, list) in o {
                    for e in list.as_array().into_iter().flatten() {
                        s.examples.push((n.clone(), e.clone()));
                    }
                }
            }
        };
        match k {
            "sample" => {
                s.covered += num(l, "secs");
                spans[at].covered += num(l, "secs");
                s.last_to = Some(num(l, "to"));
                s.commit = sget(l, "commit").unwrap_or("").to_string();
                take(&mut s, &mut spans);
            }
            "gap" => {
                s.gaps.push(Gap { from: num(l, "from"), to: num(l, "to"), secs: num(l, "secs") });
                s.last_to = Some(num(l, "to"));
                take(&mut s, &mut spans);
            }
            "install" => s.installs.push(Install {
                t: num(l, "t"),
                from: sget(l, "from").unwrap_or("").into(),
                to: sget(l, "to").unwrap_or("").into(),
            }),
            "start" => s.starts += 1,
            "stop" => s.stops += 1,
            "backfill" => s.backfill = Some(l.clone()),
            _ => {}
        }
    }
    // A gauge is the latest reading, not a sum of readings.
    for (n, d) in s.totals.iter_mut() {
        if stat(n) == Stat::Gauge {
            d.n = 0;
        }
    }
    s.met = spans.iter().all(|x| x.covered >= x.wanted);
    s.spans = spans;
    s
}

pub fn is_met(m: &Measure, lines: &[Value]) -> bool {
    summarize(m, lines).met
}

/// Whether a beat is due: it has been a beat since the ledger last heard.
pub fn due(m: &Measure, lines: &[Value], now: i64) -> bool {
    match summarize(m, lines).last_to {
        Some(t) => now - t >= m.beat(),
        None => true,
    }
}

// ---- sampling --------------------------------------------------------------------

/// Read the sources from the cursors and write what happened to the ledger:
/// the lines written, in order. `start` and `stop` also write their own line.
fn take(
    dir: &Path,
    m: &Measure,
    src: &dyn Sources,
    now: i64,
    host: &str,
    commit: &str,
    pre: Option<Value>,
    post: Option<Value>,
) -> std::io::Result<Vec<Value>> {
    std::fs::create_dir_all(dir)?;
    let ledger = read_ledger(dir, &m.name);
    let sum = summarize(m, &ledger);
    let mut cursors = cursors_load(dir, &m.name);
    let mut by_source: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for x in m.metrics.iter().filter(|x| x.source != "orders") {
        if !by_source.contains_key(&x.source) {
            let c = cursors.entry(x.source.clone()).or_default();
            by_source.insert(x.source.clone(), src.read(&x.source, c));
        }
    }
    let (mut examples, mut reach) = (BTreeMap::new(), BTreeMap::new());
    let mut deltas = fold_with(m, &by_source, m.since, &mut examples, &mut reach);
    let orders = src.orders();
    for x in m.metrics.iter().filter(|x| x.stat == Stat::Gauge) {
        let v = orders.get(x.state.as_deref().unwrap_or("")).copied().unwrap_or(0);
        deltas.insert(x.name.clone(), Delta { gauge: Some(v), ..Delta::default() });
    }
    let mut jm = Map::new();
    for x in &m.metrics {
        jm.insert(x.name.clone(), deltas[&x.name].to_json(x.stat));
    }
    let mut jex = Map::new();
    for (n, e) in examples.into_iter().filter(|(_, e)| !e.is_empty()) {
        jex.insert(n, Value::Array(e));
    }

    let mut out = Vec::new();
    out.extend(pre);
    if sum.last_to.is_some() && !sum.commit.is_empty() && !commit.is_empty() && sum.commit != commit {
        out.push(json!({"k": "install", "t": now, "from": sum.commit, "to": commit}));
    }
    match sum.last_to {
        None => {
            // The first sample: what the sources still hold, back to `since`.
            let first = reach.values().min().copied();
            let start = first.map_or(now, |f| f.max(m.since)).min(now);
            let reached: Map<String, Value> = by_source
                .keys()
                .map(|s| {
                    let r = reach.get(s);
                    (s.clone(), json!({"first": r.map(|t| util::iso_at(*t)), "back_secs": r.map(|t| (now - t).max(0))}))
                })
                .collect();
            out.push(json!({"k": "backfill", "t": now, "since": m.since, "reached": reached,
                            "covers_from": start, "short_of_since": first.map_or(false, |f| f > m.since)}));
            out.push(sample(start, now, host, commit, jm, jex));
        }
        Some(last) if now - last > gap_after(m.beat()) => out.push(json!({
            "k": "gap", "from": last, "to": now, "secs": now - last, "host": host, "metrics": jm, "examples": jex})),
        Some(last) => out.push(sample(last, now, host, commit, jm, jex)),
    }
    out.extend(post);
    append(dir, &m.name, &out)?;
    cursors_save(dir, &m.name, &cursors)?;
    Ok(out)
}

fn sample(from: i64, to: i64, host: &str, commit: &str, metrics: Map<String, Value>, examples: Map<String, Value>) -> Value {
    json!({"k": "sample", "from": from, "to": to, "from_iso": util::iso_at(from), "to_iso": util::iso_at(to),
           "secs": to - from, "host": host, "commit": commit, "metrics": metrics, "examples": examples})
}

/// At a daemon start: a `start` line, then a sample (a gap line instead if the
/// ledger has heard nothing for more than 1.5 beats).
pub fn start(dir: &Path, m: &Measure, src: &dyn Sources, now: i64, host: &str, commit: &str) -> std::io::Result<Vec<Value>> {
    take(dir, m, src, now, host, commit, Some(json!({"k": "start", "t": now, "host": host, "commit": commit})), None)
}

/// On the beat ([`Measure::beat`]; [`due`] says when).
pub fn beat(dir: &Path, m: &Measure, src: &dyn Sources, now: i64, host: &str, commit: &str) -> std::io::Result<Vec<Value>> {
    take(dir, m, src, now, host, commit, None, None)
}

/// At a clean stop: a last sample, then a `stop` line.
pub fn stop(dir: &Path, m: &Measure, src: &dyn Sources, now: i64, host: &str, commit: &str) -> std::io::Result<Vec<Value>> {
    take(dir, m, src, now, host, commit, None, Some(json!({"k": "stop", "t": now})))
}

/// A named event (the split of a paired measure that is not an install).
pub fn mark(dir: &Path, m: &Measure, name: &str, now: i64) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    append(dir, &m.name, &[json!({"k": "event", "t": now, "name": name})])
}
