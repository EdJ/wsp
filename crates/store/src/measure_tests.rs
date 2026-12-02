//! `measure`'s tests: a fake clock and scripted files in a scratch directory,
//! a real file rotated, truncated and appended to as wsp does.

use super::measure::*;
use crate::util::{epoch_of, iso_at};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};

const T0: &str = "2026-12-01T00:00:00Z";

fn t0() -> i64 {
    epoch_of(T0)
}
fn at(h: i64) -> i64 {
    t0() + h * 3600
}

fn scratch(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("wsp-measure-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(d.join("state")).unwrap();
    d
}

fn declare(from: &str, spans: Value, split: Option<&str>) -> Measure {
    let v = json!({
        "name": "wsp-611", "spans": spans, "split": split, "from": from, "reader": "wsp-611",
        "metrics": [
            {"name": "typed", "source": "cycle.log", "contains": "typed-but-unsent"},
            {"name": "stalls", "source": "cycle.log", "contains": "wait-loop stall"},
            {"name": "tell-wall", "source": "calls.jsonl", "verb": "tell", "stat": "dist"},
            {"name": "calls", "source": "calls.jsonl"},
            {"name": "cpu", "source": "calls.jsonl", "verb": "report", "stat": "sum", "value": "cpu_ms"},
            {"name": "ready", "source": "orders", "state": "ready"},
        ]
    });
    Measure::from_json(&v, t0()).unwrap()
}

/// The scripted world: files that grow, and a record of every line ever written.
struct World {
    state: PathBuf,
    cycle: Vec<String>,
    calls: Vec<String>,
}

impl World {
    fn new(dir: &Path) -> World {
        World { state: dir.join("state"), cycle: vec![], calls: vec![] }
    }
    fn put(&self, file: &str, line: &str) {
        let mut f = std::fs::OpenOptions::new().create(true).append(true).open(self.state.join(file)).unwrap();
        writeln!(f, "{line}").unwrap();
    }
    fn say(&mut self, t: i64, text: &str) {
        let l = format!("{} {text}", iso_at(t));
        self.put("cycle.log", &l);
        self.cycle.push(l);
    }
    fn call(&mut self, t: i64, verb: &str, wall: f64) {
        let l = json!({"t": iso_at(t), "verb": verb, "seat": "cpd-7", "wall_ms": wall,
                       "user_ms": 2.0, "sys_ms": 1.0, "kids_user_ms": 0.5, "kids_sys_ms": 0.5})
        .to_string();
        self.put("calls.jsonl", &l);
        self.calls.push(l);
    }
    /// What a seat and the daemon write in the hour before `h`.
    fn hour(&mut self, h: i64) {
        self.say(at(h) - 600, &format!("typed-but-unsent order wsp-{h} seat cpd-{h}"));
        if h % 3 == 0 {
            self.say(at(h) - 590, &format!("wait-loop stall seat cpd-{h}"));
        }
        self.call(at(h) - 580, "tell", (10 + h % 7) as f64);
        self.call(at(h) - 570, "report", 100.0);
    }
    fn sources(&self, h: i64) -> DirSources {
        DirSources { dir: self.state.clone(), orders: BTreeMap::from([("ready".to_string(), (h % 5) as u64)]) }
    }
    fn all(&self) -> BTreeMap<String, Vec<String>> {
        BTreeMap::from([("cycle.log".into(), self.cycle.clone()), ("calls.jsonl".into(), self.calls.clone())])
    }
}

fn kinds(lines: &[Value], k: &str) -> Vec<Value> {
    lines.iter().filter(|l| l["k"] == k).cloned().collect()
}

#[test]
fn a_scripted_week_with_a_restart_a_gap_a_rotation_a_truncation_and_an_install_is_counted_once() {
    let dir = scratch("week");
    let md = dir.join("measures");
    let m = declare(T0, json!([{"name": "window", "for": "7d"}]), None);
    let mut w = World::new(&dir);
    let mut commit = "aaa";
    start(&md, &m, &w.sources(0), at(0), "omarchy", commit).unwrap();
    let mut met_at = None;
    for h in 1..=176 {
        w.hour(h);
        let src = w.sources(h);
        if h == 100 {
            commit = "bbb";
        }
        match h {
            51..=55 => continue, // the daemon is down; seats keep writing
            56 => {
                start(&md, &m, &src, at(56), "omarchy", commit).unwrap();
                continue;
            }
            80 => {
                // calls.jsonl rotates with this hour's record unread, then a new file starts
                std::fs::rename(w.state.join("calls.jsonl"), w.state.join("calls.1.jsonl")).unwrap();
                w.call(at(80) - 300, "tell", 12.0);
            }
            _ => {}
        }
        beat(&md, &m, &src, at(h), "omarchy", commit).unwrap();
        if h == 30 {
            stop(&md, &m, &src, at(30) + 10, "omarchy", commit).unwrap();
            start(&md, &m, &src, at(30) + 130, "omarchy", commit).unwrap();
        }
        if h == 120 {
            // both files are emptied right after a sample: nothing counted is lost
            std::fs::OpenOptions::new().write(true).open(w.state.join("calls.jsonl")).unwrap().set_len(0).unwrap();
            std::fs::OpenOptions::new().write(true).open(w.state.join("cycle.log")).unwrap().set_len(0).unwrap();
        }
        let ledger = read_ledger(&md, &m.name);
        if met_at.is_none() && is_met(&m, &ledger) {
            met_at = Some(h);
        }
    }
    let ledger = read_ledger(&md, &m.name);
    let s = summarize(&m, &ledger);

    // Coverage is observed running: 174 hours of clock minus the six-hour gap, met at the 174th, and it keeps counting to the 176th.
    assert_eq!(met_at, Some(174));
    assert_eq!(coverage(&ledger), 170 * 3600, "176 hours of clock, less the gap");
    assert_eq!(s.covered, 612_000);
    assert_eq!(s.gaps, vec![Gap { from: at(50), to: at(56), secs: 21_600 }]);
    assert_eq!(s.installs, vec![Install { t: at(100), from: "aaa".into(), to: "bbb".into() }]);
    assert_eq!((s.starts, s.stops), (3, 1), "the start, the restart, the start after the gap; one clean stop");
    assert_eq!(kinds(&ledger, "backfill").len(), 1);
    // The restart's two samples are exact and contiguous.
    let secs: Vec<i64> = ledger.iter().filter(|l| l["k"] == "sample" && l["from"].as_i64().unwrap() >= at(30) && l["from"].as_i64().unwrap() < at(31)).map(|l| l["secs"].as_i64().unwrap()).collect();
    assert_eq!(secs, vec![10, 120, 3470]);
    // The gap line carries what the sources held for it, so nothing is lost either.
    let gap = &kinds(&ledger, "gap")[0];
    assert_eq!(gap["metrics"]["typed"]["n"], 6);

    // Totals equal a full read of everything ever written.
    let full = fold(&m, &w.all(), m.since);
    for x in &m.metrics {
        let (got, want) = (&s.totals[&x.name], &full[&x.name]);
        if x.name == "ready" {
            assert_eq!(got.gauge, Some(1), "a gauge is the latest reading");
            continue;
        }
        assert_eq!(got, want, "metric {}", x.name);
    }
    // And the numbers are what was written: once each, across the rotation and the truncation.
    assert_eq!(s.totals["typed"].n, 176);
    assert_eq!(s.totals["stalls"].n, 58);
    assert_eq!(s.totals["tell-wall"].n, 177);
    assert_eq!(s.totals["calls"].n, 177 + 176);
    assert_eq!(s.totals["cpu"].sum, 176.0 * 4.0);
    assert_eq!(s.totals["tell-wall"].quantile(0.5), Some(50.0));
    // An incident's example is on the line.
    assert!(s.examples.iter().any(|(n, e)| n == "typed" && e["line"].as_str().unwrap().contains("typed-but-unsent order wsp-")));

    // The cursors sit beside the ledger and are not in it.
    assert!(cursors_path(&md, &m.name).exists());
    assert!(!std::fs::read_to_string(ledger_path(&md, &m.name)).unwrap().contains("offset"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_measure_added_in_the_past_backfills_from_what_the_sources_still_hold_and_says_how_far() {
    let dir = scratch("backfill");
    let md = dir.join("measures");
    let now = at(100);
    let mut w = World::new(&dir);
    for d in [48, 36, 12, 1] {
        w.say(now - d * 3600, "typed-but-unsent order wsp-1 seat cpd-1");
    }
    // Asked for three days back; the file starts two days back.
    let m = declare(&iso_at(now - 3 * 86_400), json!([{"for": "7d"}]), None);
    start(&md, &m, &w.sources(0), now, "h", "aaa").unwrap();
    let ledger = read_ledger(&md, &m.name);
    let b = &kinds(&ledger, "backfill")[0];
    assert_eq!(b["reached"]["cycle.log"]["back_secs"], 48 * 3600);
    assert_eq!(b["short_of_since"], true);
    assert_eq!(b["covers_from"], now - 48 * 3600);
    assert_eq!(coverage(&ledger), 48 * 3600);
    assert_eq!(summarize(&m, &ledger).totals["typed"].n, 4);

    // Asked for one day back, records before it are not counted.
    let dir = scratch("backfill2");
    let md = dir.join("measures");
    let mut w = World::new(&dir);
    for d in [48, 36, 12, 1] {
        w.say(now - d * 3600, "typed-but-unsent order wsp-1 seat cpd-1");
    }
    let m = declare(&iso_at(now - 86_400), json!([{"for": "7d"}]), None);
    start(&md, &m, &w.sources(0), now, "h", "aaa").unwrap();
    let ledger = read_ledger(&md, &m.name);
    assert_eq!(kinds(&ledger, "backfill")[0]["short_of_since"], false);
    assert_eq!(coverage(&ledger), 86_400);
    assert_eq!(summarize(&m, &ledger).totals["typed"].n, 2);
}

#[test]
fn a_paired_measure_is_two_spans_split_at_the_install() {
    let dir = scratch("paired");
    let md = dir.join("measures");
    let m = declare(T0, json!([{"name": "before", "for": "2h"}, {"name": "after", "for": "2h"}]), Some("install"));
    assert_eq!(m.beat(), 300);
    let mut w = World::new(&dir);
    start(&md, &m, &w.sources(0), at(0), "h", "aaa").unwrap();
    let mut met_at = None;
    for i in 1..=60 {
        let t = t0() + i * 300;
        w.say(t - 60, "typed-but-unsent order wsp-1 seat cpd-1");
        beat(&md, &m, &w.sources(0), t, "h", if i < 25 { "aaa" } else { "bbb" }).unwrap();
        let l = read_ledger(&md, &m.name);
        if met_at.is_none() && is_met(&m, &l) {
            met_at = Some(i);
        }
        if i == 24 {
            let s = summarize(&m, &l);
            assert!(!s.met, "the after span has seen nothing");
            assert_eq!((s.spans[0].covered, s.spans[1].covered), (7200, 0));
        }
    }
    assert_eq!(met_at, Some(48));
    let s = summarize(&m, &read_ledger(&md, &m.name));
    assert_eq!(s.installs.len(), 1);
    assert_eq!(s.spans[0].totals["typed"].n, 24);
    assert_eq!(s.spans[1].totals["typed"].n, 36, "an after span keeps collecting past its want");
    assert_eq!(s.spans[0].name, "before");
}

#[test]
fn a_named_event_splits_a_measure_like_an_install_and_spans_parse() {
    let dir = scratch("event");
    let md = dir.join("measures");
    let m = declare(T0, json!([{"name": "a", "for": "1h"}, {"name": "b", "for": "1h"}]), Some("flag"));
    let w = World::new(&dir);
    start(&md, &m, &w.sources(0), at(0), "h", "aaa").unwrap();
    for i in 1..=24 {
        if i == 13 {
            mark(&md, &m, "flag", t0() + 12 * 300).unwrap();
        }
        beat(&md, &m, &w.sources(0), t0() + i * 300, "h", "aaa").unwrap();
    }
    let s = summarize(&m, &read_ledger(&md, &m.name));
    assert_eq!((s.spans[0].covered, s.spans[1].covered, s.met), (3600, 3600, true));
    assert_eq!([parse_span("90m"), parse_span("24h"), parse_span("14d"), parse_span("2w"), parse_span("x")], [Some(5400), Some(86_400), Some(1_209_600), Some(1_209_600), None]);
    assert_eq!((beat_for_secs(3600), beat_for_secs(86_400), beat_for_secs(14 * 86_400)), (300, 300, 3600));
}

#[test]
fn a_declaration_is_refused_when_it_cannot_be_read_and_survives_a_save() {
    let bad = |v: Value| Measure::from_json(&v, 0).unwrap_err();
    assert!(bad(json!({"name": "x", "metrics": [{"name": "a", "source": "cycle.log"}]})).contains("span"));
    assert!(bad(json!({"name": "x", "for": "1h", "metrics": [{"name": "a", "source": "orders", "stat": "count"}]})).contains("gauge"));
    assert!(bad(json!({"name": "../x", "for": "1h", "metrics": []})).contains("name"));
    assert!(bad(json!({"name": "x", "spans": [{"for": "1h"}, {"for": "1h"}], "metrics": [{"name": "a", "source": "cycle.log"}]})).contains("split"));
    let dir = scratch("decl");
    let raw = json!([{"name": "a", "source": "cycle.log", "contains": "x"}]);
    let m = Measure::from_json(&json!({"name": "m1", "for": "24h", "from": "wsp-611", "reader": "wsp-611", "metrics": raw}), 77).unwrap();
    assert_eq!(m.since, 77, "a row as `from` starts it now");
    save(&dir, &m, &raw).unwrap();
    assert_eq!(load(&dir, "m1").unwrap(), Measure { since: 77, ..m });
    assert_eq!(names(&dir), vec!["m1".to_string()]);
}

#[test]
fn a_tick_record_is_not_a_call_and_ticks_and_their_children_are_counted_by_kind() {
    let v = json!({
        "name": "k", "spans": [{"name": "w", "for": "1d"}], "from": T0, "reader": "r",
        "metrics": [
            {"name": "calls", "source": "calls.jsonl"},
            {"name": "wall", "source": "calls.jsonl", "stat": "dist"},
            {"name": "ticks", "source": "calls.jsonl", "kind": "tick"},
            {"name": "renders", "source": "calls.jsonl", "kind": "tick", "child": "compound-reader"},
        ]
    });
    let m = Measure::from_json(&v, t0()).unwrap();
    let t = iso_at(at(1));
    let call = json!({"k": "call", "t": t, "verb": "tell", "wall_ms": 10.0}).to_string();
    let bare = json!({"t": t, "verb": "tell", "wall_ms": 20.0}).to_string(); // an old record has no k: a call
    let tick = |n: u64| {
        json!({"k": "tick", "t": t, "wall_ms": 500.0, "children": {"compound-reader": {"ms": 1.0, "n": n}, "df": {"ms": 1.0, "n": 9}}})
            .to_string()
    };
    let lines = vec![call, tick(2), bare, tick(3), tick(0)];
    let got = fold(&m, &BTreeMap::from([("calls.jsonl".to_string(), lines)]), t0());
    let n = |name: &str| got[name].n;
    assert_eq!((n("calls"), n("wall"), n("ticks"), n("renders")), (2, 2, 3, 5));
}
