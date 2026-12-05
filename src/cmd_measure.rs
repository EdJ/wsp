//! `wsp measure` (wsp-778): a measure over a span of time is declared, sampled
//! by the daemon into a ledger in the store, and read from the ledger. The
//! core is `wsp_store::measure`; this is the verbs and the daemon's three
//! calls (a start, a beat, a clean stop).
//!
//! A measure whose coverage has not reached its span is `collecting`: no seat,
//! governor or list slot is held for it. Reading it before then is an
//! **interim** read, and says so.

use std::collections::BTreeMap;
use std::sync::Mutex;

use serde_json::{json, Value};
use wsp_store::measure::{self as m, Delta, Measure, Stat, Summary};

use crate::base::args::Args;
use crate::store::Store;
use crate::util;

const USAGE: &str = "wsp measure add <name> --for SPAN|--spans a=SPAN,b=SPAN [--split install|EVENT] --metrics FILE [--from ROW|DATE] [--reader|--reads ROW]\n       wsp measure ls [--json]\n       wsp measure status [<name>] [--json]\n       wsp measure report <name> [--json]\n       wsp measure mark <name> <event>\n       wsp measure sample [<name>]\n       wsp measure rm <name>";

/// The orders by state the daemon last counted, for a stop that has no store to count from.
static LAST_ORDERS: Mutex<BTreeMap<String, u64>> = Mutex::new(BTreeMap::new());

fn orders_of(store: &Store) -> BTreeMap<String, u64> {
    let mut o: BTreeMap<String, u64> = BTreeMap::new();
    for t in store.tasks() {
        *o.entry(t.status().as_str().to_string()).or_default() += 1;
    }
    if let Ok(mut l) = LAST_ORDERS.lock() {
        *l = o.clone();
    }
    o
}

fn sources(state: &std::path::Path, orders: BTreeMap<String, u64>) -> m::DirSources {
    m::DirSources { dir: state.to_path_buf(), orders }
}

fn commit() -> String {
    crate::base::stamp::build_stamp()
}

// ---- the daemon's calls ----------------------------------------------------

/// Every declared measure, sampled: at a daemon start (a gap line if the
/// ledger heard nothing for more than 1.5 beats).
pub fn on_start(store: &Store) {
    each(store, |dir, x, src, now| m::start(dir, x, src, now, &util::hostname(), &commit()));
}

/// Every measure whose beat is due. Cheap when none is: one ledger read each.
pub fn on_beat(store: &Store) {
    each(store, |dir, x, src, now| {
        if m::due(x, &m::read_ledger(dir, &x.name), now) {
            m::beat(dir, x, src, now, &util::hostname(), &commit())
        } else {
            Ok(vec![])
        }
    });
}

/// At a clean stop, from the signal watcher: no store, so the last orders.
pub fn on_stop(root: &std::path::Path, state: &std::path::Path) {
    let dir = m::dir_of(root);
    let orders = LAST_ORDERS.lock().map(|l| l.clone()).unwrap_or_default();
    let src = sources(state, orders);
    for n in m::names(&dir) {
        if let Ok(x) = m::load(&dir, &n) {
            let _ = m::stop(&dir, &x, &src, util::epoch_secs(), &util::hostname(), &commit());
        }
    }
}

fn each(store: &Store, f: impl Fn(&std::path::Path, &Measure, &m::DirSources, i64) -> std::io::Result<Vec<Value>>) {
    let dir = m::dir_of(&store.root);
    let names = m::names(&dir);
    if names.is_empty() {
        return;
    }
    let src = sources(&store.state, orders_of(store));
    let now = util::epoch_secs();
    for n in names {
        match m::load(&dir, &n) {
            Ok(x) => {
                if let Err(e) = f(&dir, &x, &src, now) {
                    eprintln!("wsp measure: {n}: {e}");
                }
            }
            Err(e) => eprintln!("wsp measure: {e}"),
        }
    }
}

// ---- verbs --------------------------------------------------------------------

pub fn measure(store: &Store, args: &Args) -> i32 {
    let sub = args.rest.first().map(String::as_str).unwrap_or("status");
    let rest = args.rest.get(1..).unwrap_or(&[]);
    match sub {
        "add" => add(store, args, rest),
        "ls" => ls(store, args),
        "status" => status(store, args, rest.first().map(String::as_str)),
        "report" => match rest.first() {
            Some(n) => report(store, args, n),
            None => usage("report takes a measure name"),
        },
        "mark" => match (rest.first(), rest.get(1)) {
            (Some(n), Some(e)) => mark(store, n, e),
            _ => usage("mark takes a measure name and an event"),
        },
        "sample" => sample(store, rest.first().map(String::as_str)),
        "rm" => match rest.first() {
            Some(n) => rm(store, n),
            None => usage("rm takes a measure name"),
        },
        o => usage(&format!("`{o}` is not a measure verb")),
    }
}

fn usage(why: &str) -> i32 {
    eprintln!("wsp: {why}\nusage: {USAGE}");
    2
}

fn add(store: &Store, args: &Args, rest: &[String]) -> i32 {
    let Some(name) = rest.first() else { return usage("add takes a measure name") };
    let dir = m::dir_of(&store.root);
    if m::decl_path(&dir, name).exists() {
        eprintln!("wsp: measure {name} is already declared (`wsp measure rm {name}` first)");
        return 1;
    }
    let Some(file) = args.get("metrics") else { return usage("add needs --metrics FILE") };
    let text = match std::fs::read_to_string(&file) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("wsp: {file}: {e}");
            return 1;
        }
    };
    let parsed: Value = match serde_json::from_str(&text) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("wsp: {file}: not JSON: {e}");
            return 1;
        }
    };
    let metrics = if parsed.is_array() { parsed } else { parsed.get("metrics").cloned().unwrap_or(Value::Null) };
    let mut decl = json!({"name": name, "metrics": metrics});
    if let Some(s) = args.get("spans") {
        let spans: Vec<Value> = s
            .split(',')
            .map(|p| match p.split_once('=') {
                Some((n, f)) => json!({"name": n.trim(), "for": f.trim()}),
                None => json!({"for": p.trim()}),
            })
            .collect();
        decl["spans"] = Value::Array(spans);
    } else if let Some(f) = args.get("for") {
        decl["for"] = json!(f);
    }
    for k in ["split", "from", "reader"] {
        if let Some(v) = args.get(k) {
            decl[k] = json!(v);
        }
    }
    if let Some(v) = args.get("reads") {
        decl["reader"] = json!(v);
    }
    if decl.get("reader").is_none() {
        if let Some(f) = decl.get("from").and_then(Value::as_str).filter(|f| store.task(f).is_some()) {
            decl["reader"] = json!(f);
        }
    }
    let x = match Measure::from_json(&decl, util::epoch_secs()) {
        Ok(x) => x,
        Err(e) => {
            eprintln!("wsp: {e}");
            return 1;
        }
    };
    if let Err(e) = m::save(&dir, &x, &decl["metrics"]) {
        eprintln!("wsp: measure {name}: {e}");
        return 1;
    }
    // First sample at once: a `--from` in the past backfills what the sources still hold.
    let src = sources(&store.state, orders_of(store));
    match m::start(&dir, &x, &src, util::epoch_secs(), &util::hostname(), &commit()) {
        Ok(lines) => {
            let back = lines.iter().find(|l| l["k"] == "backfill");
            let note = back.map(|b| format!(", backfilled from {}", b["covers_from"].as_i64().map(util::iso_at).unwrap_or_default())).unwrap_or_default();
            println!("measure {name}: collecting {} of {}{note}", fmt_secs(0), fmt_secs(x.total_secs()));
            0
        }
        Err(e) => {
            eprintln!("wsp: measure {name} declared; first sample failed: {e}");
            1
        }
    }
}

fn names_or(store: &Store, one: Option<&str>) -> Result<Vec<String>, i32> {
    let dir = m::dir_of(&store.root);
    match one {
        Some(n) => {
            if m::decl_path(&dir, n).exists() {
                Ok(vec![n.to_string()])
            } else {
                eprintln!("wsp: no measure {n}");
                Err(1)
            }
        }
        None => Ok(m::names(&dir)),
    }
}

fn read(store: &Store, name: &str) -> Result<(Measure, Summary), String> {
    let dir = m::dir_of(&store.root);
    let x = m::load(&dir, name)?;
    let s = m::summarize(&x, &m::read_ledger(&dir, name));
    Ok((x, s))
}

fn ls(store: &Store, args: &Args) -> i32 {
    let names = m::names(&m::dir_of(&store.root));
    let mut rows = Vec::new();
    for n in &names {
        if let Ok((x, s)) = read(store, n) {
            rows.push((x, s));
        }
    }
    if args.json() {
        let v: Vec<Value> = rows.iter().map(|(x, s)| json!({"name": x.name, "state": state(s), "covered_secs": s.covered, "wanted_secs": x.total_secs(), "reader": x.reader})).collect();
        println!("{}", json!({"measures": v}));
        return 0;
    }
    if rows.is_empty() {
        println!("no measures declared");
    }
    for (x, s) in rows {
        println!("{:<20} {:<10} {} of {}  {}", x.name, state(&s), fmt_secs(s.covered), fmt_secs(x.total_secs()), x.reader);
    }
    0
}

fn state(s: &Summary) -> &'static str {
    if s.met {
        "met"
    } else {
        "collecting"
    }
}

fn status(store: &Store, args: &Args, one: Option<&str>) -> i32 {
    let names = match names_or(store, one) {
        Ok(n) => n,
        Err(c) => return c,
    };
    let mut out = Vec::new();
    for n in &names {
        match read(store, n) {
            Ok((x, s)) => out.push((x, s)),
            Err(e) => {
                eprintln!("wsp: {e}");
                return 1;
            }
        }
    }
    if args.json() {
        let v: Vec<Value> = out.iter().map(|(x, s)| view(x, s, false)).collect();
        println!("{}", if one.is_some() { v.into_iter().next().unwrap_or(Value::Null) } else { json!({"measures": v}) });
        return 0;
    }
    if out.is_empty() {
        println!("no measures declared");
    }
    for (x, s) in &out {
        print_status(x, s, false);
    }
    0
}

fn report(store: &Store, args: &Args, name: &str) -> i32 {
    let (x, s) = match read(store, name) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("wsp: {e}");
            return 1;
        }
    };
    if args.json() {
        println!("{}", view(&x, &s, true));
        return 0;
    }
    print_status(&x, &s, true);
    0
}

fn mark(store: &Store, name: &str, event: &str) -> i32 {
    let dir = m::dir_of(&store.root);
    match m::load(&dir, name).and_then(|x| m::mark(&dir, &x, event, util::epoch_secs()).map_err(|e| e.to_string())) {
        Ok(()) => {
            println!("measure {name}: event {event}");
            0
        }
        Err(e) => {
            eprintln!("wsp: {e}");
            1
        }
    }
}

fn sample(store: &Store, one: Option<&str>) -> i32 {
    let names = match names_or(store, one) {
        Ok(n) => n,
        Err(c) => return c,
    };
    let dir = m::dir_of(&store.root);
    let src = sources(&store.state, orders_of(store));
    for n in names {
        let r = m::load(&dir, &n).map_err(|e| e.to_string()).and_then(|x| m::beat(&dir, &x, &src, util::epoch_secs(), &util::hostname(), &commit()).map_err(|e| e.to_string()));
        match r {
            Ok(l) => println!("measure {n}: {} line(s)", l.len()),
            Err(e) => {
                eprintln!("wsp: {e}");
                return 1;
            }
        }
    }
    0
}

fn rm(store: &Store, name: &str) -> i32 {
    let dir = m::dir_of(&store.root);
    if !m::decl_path(&dir, name).exists() {
        eprintln!("wsp: no measure {name}");
        return 1;
    }
    for p in [m::decl_path(&dir, name), m::cursors_path(&dir, name)] {
        let _ = std::fs::remove_file(p);
    }
    // The ledger is the record: it stays, and is named.
    println!("measure {name}: removed; its ledger {} is kept", m::ledger_path(&dir, name).display());
    0
}

// ---- reading ----------------------------------------------------------------

fn fmt_secs(s: i64) -> String {
    let s = s.max(0);
    if s >= 86_400 {
        format!("{:.1} d", s as f64 / 86_400.0)
    } else if s >= 3600 {
        format!("{:.1} h", s as f64 / 3600.0)
    } else {
        format!("{} min", s / 60)
    }
}

fn stat_of(x: &Measure, metric: &str) -> Stat {
    x.metrics.iter().find(|y| y.name == metric).map_or(Stat::Count, |y| y.stat)
}

fn delta_json(d: &Delta, stat: Stat) -> Value {
    match stat {
        Stat::Gauge => json!({"gauge": d.gauge.unwrap_or(0)}),
        Stat::Count => json!({"n": d.n}),
        Stat::Sum => json!({"n": d.n, "sum": d.sum}),
        Stat::Dist => json!({"n": d.n, "sum": d.sum, "min": d.min, "max": d.max, "p50": d.quantile(0.5), "p95": d.quantile(0.95)}),
    }
}

fn delta_text(d: &Delta, stat: Stat) -> String {
    match stat {
        Stat::Gauge => format!("{} (latest)", d.gauge.unwrap_or(0)),
        Stat::Count => format!("{}", d.n),
        Stat::Sum => format!("{} calls, sum {:.0}", d.n, d.sum),
        Stat::Dist => format!(
            "{} calls, sum {:.0}, min {:.0}, p50 {:.0}, p95 {:.0}, max {:.0}",
            d.n,
            d.sum,
            d.min.unwrap_or(0.0),
            d.quantile(0.5).unwrap_or(0.0),
            d.quantile(0.95).unwrap_or(0.0),
            d.max.unwrap_or(0.0)
        ),
    }
}

/// The pinned `--json` shape of `status` and `report`. `report` adds `interim`
/// (true while the span is not covered) and the examples kept.
fn view(x: &Measure, s: &Summary, report: bool) -> Value {
    let totals = |t: &BTreeMap<String, Delta>| -> Value {
        Value::Object(t.iter().map(|(n, d)| (n.clone(), delta_json(d, stat_of(x, n)))).collect())
    };
    let mut v = json!({
        "name": x.name,
        "state": state(s),
        "reader": x.reader,
        "from": x.from,
        "since": x.since,
        "covered_secs": s.covered,
        "wanted_secs": x.total_secs(),
        "spans": s.spans.iter().map(|p| json!({"name": p.name, "wanted_secs": p.wanted, "covered_secs": p.covered, "totals": totals(&p.totals)})).collect::<Vec<_>>(),
        "gaps": s.gaps.iter().map(|g| json!({"from": g.from, "to": g.to, "secs": g.secs})).collect::<Vec<_>>(),
        "installs": s.installs.iter().map(|i| json!({"t": i.t, "from": i.from, "to": i.to})).collect::<Vec<_>>(),
        "starts": s.starts,
        "stops": s.stops,
        "totals": totals(&s.totals),
        "commit": s.commit,
        "last_to": s.last_to,
        "backfill": s.backfill,
    });
    if report {
        v["interim"] = json!(!s.met);
    }
    v["examples"] = Value::Array(s.examples.iter().rev().take(if report { 20 } else { 5 }).rev().map(|(n, e)| json!({"metric": n, "example": e})).collect());
    v
}

fn print_status(x: &Measure, s: &Summary, report: bool) {
    let pct = if x.total_secs() > 0 { s.covered * 100 / x.total_secs() } else { 0 };
    if report && !s.met {
        println!("INTERIM — {} of {} covered; not the result", fmt_secs(s.covered), fmt_secs(x.total_secs()));
    }
    println!("{}  {}  {} of {} ({pct}%)  reader {}", x.name, state(s), fmt_secs(s.covered), fmt_secs(x.total_secs()), if x.reader.is_empty() { "-" } else { &x.reader });
    if s.spans.len() > 1 {
        for p in &s.spans {
            println!("  span {:<10} {} of {}", p.name, fmt_secs(p.covered), fmt_secs(p.wanted));
        }
    }
    let gap_secs: i64 = s.gaps.iter().map(|g| g.secs).sum();
    println!("  gaps {} ({}), installs {}, starts {}, stops {}", s.gaps.len(), fmt_secs(gap_secs), s.installs.len(), s.starts, s.stops);
    for g in &s.gaps {
        println!("    gap {} → {} ({})", util::iso_at(g.from), util::iso_at(g.to), fmt_secs(g.secs));
    }
    for i in &s.installs {
        println!("    install {} {} → {}", util::iso_at(i.t), i.from, i.to);
    }
    if let Some(b) = &s.backfill {
        if b["short_of_since"] == true {
            println!("  backfill: the sources reach back only to {}", b["covers_from"].as_i64().map(util::iso_at).unwrap_or_default());
        }
    }
    for (n, d) in &s.totals {
        println!("  {n:<20} {}", delta_text(d, stat_of(x, n)));
        if s.spans.len() > 1 {
            for p in &s.spans {
                if let Some(d) = p.totals.get(n) {
                    println!("    {:<18} {}", p.name, delta_text(d, stat_of(x, n)));
                }
            }
        }
    }
    let keep = if report { 20 } else { 3 };
    let ex: Vec<_> = s.examples.iter().rev().take(keep).collect();
    if !ex.is_empty() {
        println!("  latest incidents:");
        for (n, e) in ex.into_iter().rev() {
            println!("    {n}: {}", e.as_str().map(str::to_string).unwrap_or_else(|| e.to_string()));
        }
    }
}

/// The verbs this module answers to.
pub const VERBS: &[crate::verbs::Verb] = &[crate::verbs::Verb {
    names: &["measure"],
    run: measure,
    help: &[
        crate::verbs::Help {
            section: crate::verbs::Section::Tasks,
            order: 200,
            text: r##"  wsp measure add <name> --for SPAN|--spans a=SPAN,b=SPAN [--split install|EVENT] --metrics FILE [--from ROW|DATE] [--reader|--reads ROW]
                                    declare a measure over a span of time (1h, 24h,
                                    7d, 14d): the daemon samples it into a ledger in
                                    the store as it runs, and no seat is held while
                                    it collects"##,
        },
        crate::verbs::Help {
            section: crate::verbs::Section::Tasks,
            order: 201,
            text: r##"  wsp measure status [<name>] [--json]
                                    coverage (the sum of sampled intervals), gaps,
                                    installs and the running totals per metric"##,
        },
        crate::verbs::Help {
            section: crate::verbs::Section::Tasks,
            order: 202,
            text: r##"  wsp measure ls [--json]
                                    the declared measures and how far each is"##,
        },
        crate::verbs::Help {
            section: crate::verbs::Section::Tasks,
            order: 203,
            text: r##"  wsp measure report <name> [--json]
                                    the read of the ledger, labelled interim until
                                    the span is covered"##,
        },
        crate::verbs::Help {
            section: crate::verbs::Section::Tasks,
            order: 204,
            text: r##"  wsp measure mark <name> <event> | sample [<name>] | rm <name>
                                    an event that splits a paired measure; a sample
                                    now; remove a declaration (its ledger stays)"##,
        },
    ],
}];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testkit::store;

    fn args(v: &[&str]) -> Args {
        Args::parse(std::iter::once("measure").chain(v.iter().copied()).map(String::from).collect())
    }

    fn declared(tag: &str, span: &str) -> Store {
        let s = store(tag);
        std::fs::write(
            s.state.join("cycle.log"),
            "t typed-but-unsent a\nt wait-loop stall b\nt typed-but-unsent c\n",
        )
        .unwrap();
        std::fs::write(
            s.root.join("metrics.json"),
            r#"[{"name":"typed","source":"cycle.log","contains":"typed-but-unsent"},
                {"name":"stalls","source":"cycle.log","contains":"wait-loop stall"}]"#,
        )
        .unwrap();
        let f = s.root.join("metrics.json");
        let a = args(&["add", "wsp-611", "--for", span, "--metrics", f.to_str().unwrap(), "--reader", "wsp-611"]);
        assert_eq!(measure(&s, &a), 0);
        s
    }

    #[test]
    fn add_samples_at_once_and_status_is_collecting() {
        let s = declared("measure-add", "14d");
        let dir = m::dir_of(&s.root);
        let (x, sum) = read(&s, "wsp-611").unwrap();
        assert!(!sum.met, "a fresh 14 d measure is collecting");
        assert_eq!(sum.totals["typed"].n, 2);
        assert_eq!(sum.totals["stalls"].n, 1);
        let v = view(&x, &sum, false);
        assert_eq!(v["state"], "collecting");
        assert_eq!(v["wanted_secs"], 14 * 86_400);
        assert_eq!(v["totals"]["typed"], json!({"n": 2}));
        assert_eq!(view(&x, &sum, true)["interim"], true);
        // The pinned keys of `--json`.
        let mut keys: Vec<_> = v.as_object().unwrap().keys().cloned().collect();
        keys.sort();
        assert_eq!(
            keys,
            ["backfill", "commit", "covered_secs", "examples", "from", "gaps", "installs", "last_to", "name", "reader", "since", "spans", "starts", "state", "stops", "totals", "wanted_secs"]
        );
        assert!(m::ledger_path(&dir, "wsp-611").exists());
        // Declaring it twice is refused, and rm keeps the ledger.
        let f = s.root.join("metrics.json");
        assert_eq!(measure(&s, &args(&["add", "wsp-611", "--for", "1h", "--metrics", f.to_str().unwrap()])), 1);
        assert_eq!(measure(&s, &args(&["rm", "wsp-611"])), 0);
        assert!(m::ledger_path(&dir, "wsp-611").exists() && !m::decl_path(&dir, "wsp-611").exists());
    }

    #[test]
    fn a_bad_declaration_is_refused() {
        let s = store("measure-bad");
        std::fs::write(s.root.join("m.json"), r#"[{"name":"x","source":"cycle.log"}]"#).unwrap();
        let f = s.root.join("m.json");
        assert_eq!(measure(&s, &args(&["add", "x", "--for", "soon", "--metrics", f.to_str().unwrap()])), 1);
        assert_eq!(measure(&s, &args(&["add", "x", "--metrics", f.to_str().unwrap()])), 1);
        assert!(m::names(&m::dir_of(&s.root)).is_empty());
    }

    #[test]
    fn the_daemon_calls_start_beat_and_stop_without_holding_anything() {
        let s = declared("measure-daemon", "1h");
        // Not due: a beat just wrote, so nothing is added.
        let before = m::read_ledger(&m::dir_of(&s.root), "wsp-611").len();
        on_beat(&s);
        assert_eq!(m::read_ledger(&m::dir_of(&s.root), "wsp-611").len(), before);
        on_start(&s);
        let lines = m::read_ledger(&m::dir_of(&s.root), "wsp-611");
        assert!(lines.iter().any(|l| l["k"] == "start"));
        on_stop(&s.root, &s.state);
        let lines = m::read_ledger(&m::dir_of(&s.root), "wsp-611");
        assert_eq!(lines.last().unwrap()["k"], "stop");
        // No task, no seat: a measure is files in the store.
        assert!(s.tasks().is_empty());
    }
}
