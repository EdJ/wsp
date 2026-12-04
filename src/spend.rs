//! `wsp spend [--json]` — token usage and cost over the last 30 days, for
//! compound's governance view (wsp-661; compounding-744 draws it, -745 joins
//! it).
//!
//! **The figures are the stop ledger** (`<state>/spent.jsonl`): one line per
//! ended seat, its tokens and its `cost` in micro-dollars at list prices
//! ([`crate::cmd_burn`]), dated by `ended`. A session is one ledger line; a seat
//! still up is in no day yet (`wsp burn` has it).
//!
//! **Each line is placed by the entry whose session it is**, by the join
//! `wsp attempts --cost` and `wsp worklist cost` make ([`crate::cmd_cost`]): a
//! list's governor and barrier-check seats, a row's verifier passes, then a
//! row's attempts (claims and legs), first one wins. Seat ids are handed out
//! again, so an entry holds the session [`Sessions::reading`] reads for it, not
//! every line of its id (`wsp-932`). A row is in the first list that holds it;
//! its project is its own, else its list's home. Rows are read live and
//! archived. A session is `unplaced` when no entry reads its line, or the one
//! that does names no project; the report counts each. Only the passes and
//! attempts of rows written since the window opened are asked after.
//!
//! **A session two rows shared on one seat**, whose line names no transcript,
//! is read for neither (`wsp-1030`: no line says which part is whose). The seat
//! still held it, so after every entry that reads one, it is placed on the
//! later claim, the one it ended in (`wsp-1039`). That places the session; each
//! attempt's figures stay its own claim's.
//!
//! **A landed row** is one with a verifier's `holds` decided in the 30 days;
//! the cost per landed row is the 30 days' cost over them.

use std::cmp::Reverse;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

use serde_json::{json, Value};

use crate::cmd_attempts::attempts_of;
use crate::cmd_cost::Sessions;
use crate::store::Store;
pub use wsp_view::spend::{Line, Place};
use crate::util::{self, Paint};
use crate::base::args::Args;

const DAY: i64 = 86_400;
const WINDOW: i64 = 30;

pub fn ledger(state: &Path) -> Vec<Line> {
    let (lines, _) = crate::cmd_burn::read_ledger(state, None);
    lines
        .into_iter()
        .filter_map(|v| {
            let n = |k: &str| v[k].as_u64().unwrap_or(0);
            Some(Line {
                seat: v["seat"].as_str()?.to_string(),
                ended: util::epoch_of(v["ended"].as_str()?),
                model: v["model"].as_str().unwrap_or("").to_string(),
                micros: n("cost"),
                input: n("input"),
                output: n("output"),
                cache_read: n("cache_read"),
                cache_write: n("cache_write"),
                turns: n("turns"),
            })
        })
        .filter(|l| l.ended > 0)
        .collect()
}

/// What a session is placed under: its seat id alone names every seat that has
/// had it.
fn session_key(seat: &str, ended: i64) -> String {
    format!("{seat}@{ended}")
}

/// A row's claim or leg: where it sat, since when, and where the row is.
struct Claim {
    pane: String,
    opened: i64,
    row: String,
    place: Place,
}

/// Whether a ledger line names a transcript that says when its session began.
fn names_a_transcript(line: &Value) -> bool {
    let named = ["transcript", "session_id"].iter().find_map(|k| line[*k].as_str().filter(|v| !v.is_empty()));
    named.and_then(crate::timeline::first_act).is_some()
}

/// The sessions the store's entries have placed so far.
struct Placer {
    sessions: Sessions,
    /// The latest of the lines to place, by seat id: an entry opened after it
    /// read none of them, and is not asked after.
    latest: HashMap<String, i64>,
    out: HashMap<String, Place>,
}

impl Placer {
    /// The session of the entry that opened on `pane` at `at` is `place`'s,
    /// unless an entry before it holds it.
    fn put(&mut self, pane: &str, at: &str, place: impl FnOnce() -> Place) {
        let opened = util::epoch_of(at);
        if self.latest.get(pane).is_none_or(|t| *t < opened) {
            return;
        }
        let Some(ended) = self.sessions.reading(pane, opened).and_then(|r| r["ended"].as_str().map(util::epoch_of)) else { return };
        self.out.entry(session_key(pane, ended)).or_insert_with(place);
    }

    /// Place each session two rows shared: the first line of the seat since the
    /// earlier row's claim, ended after the later one's, naming no transcript.
    /// The latest claim is asked first, so it holds a session more rows shared.
    fn put_shared(&mut self, mut claims: Vec<Claim>) {
        claims.sort_by_key(|c| Reverse(c.opened));
        for (i, c) in claims.iter().enumerate() {
            if self.latest.get(&c.pane).is_none_or(|t| *t < c.opened) {
                continue;
            }
            let Some(before) = claims[i + 1..].iter().find(|b| b.pane == c.pane && b.row != c.row && b.opened < c.opened) else { continue };
            let first = self
                .sessions
                .ledger()
                .lines(&c.pane)
                .iter()
                .map(|l| (l["ended"].as_str().map_or(0, util::epoch_of), l))
                .filter(|l| l.0 >= before.opened)
                .min_by_key(|l| l.0);
            let Some((ended, line)) = first else { continue };
            if ended >= c.opened && !names_a_transcript(line) {
                self.out.entry(session_key(&c.pane, ended)).or_insert_with(|| c.place.clone());
            }
        }
    }
}

/// The place of every session of `lines` an entry reads, by [`session_key`]
/// (the order is in the module docs), and the rows with a `holds` decided at or
/// after `since`.
fn places(store: &Store, lines: &[Line], since: i64) -> (HashMap<String, Place>, usize) {
    let heads = store.task_heads();
    // A row filed away since its seat ran is placed as it was when live.
    let archived = store.archived_tasks();
    let lists = store.worklists();
    let index = crate::resolve::Index::new(store.projects());
    // Live last: a live row answers for its id before an archived one.
    let project_of: HashMap<&str, &Option<String>> =
        archived.iter().map(|t| (t.id.as_str(), &t.project)).chain(heads.iter().map(|h| (h.id.as_str(), &h.project))).collect();
    let home: HashMap<String, Option<String>> = lists
        .iter()
        .map(|w| (w.id.clone(), crate::worklist::home_with(w, &index, |id| project_of.get(id).map(|p| (*p).clone())).map(|h| h.project)))
        .collect();
    let at_list = |id: &str| Place { list: Some(id.to_string()), project: home.get(id).cloned().flatten() };
    let mut latest: HashMap<String, i64> = HashMap::new();
    for l in lines {
        let t = latest.entry(l.seat.clone()).or_default();
        *t = (*t).max(l.ended);
    }
    let mut placer = Placer { sessions: Sessions::of(store), latest, out: HashMap::new() };

    // A governor's seat: a list's when the scope is a list (the seats
    // `cmd_cost::governors` counts for it, which reads the log once a list),
    // else its project's own. Only the lines that can be one are parsed.
    let events = std::fs::read_to_string(store.state_file("events.jsonl")).unwrap_or_default();
    for e in events.lines().filter(|l| l.contains("\"governor-set\"")).filter_map(|l| serde_json::from_str::<Value>(l).ok()) {
        let (Some(p), Some(ws)) = (e["data"]["project"].as_str(), e["data"]["workspace"].as_str()) else { continue };
        let place = if home.contains_key(p) { at_list(p) } else { Place { list: None, project: Some(p.to_string()) } };
        placer.put(ws, e["ts"].as_str().unwrap_or(""), || place);
    }
    let mut list_of: HashMap<String, String> = HashMap::new();
    for w in &lists {
        let groups = w.groups();
        for m in groups.iter().flat_map(|g| g.members.iter()) {
            list_of.entry(m.clone()).or_insert_with(|| w.id.clone());
        }
        for c in groups.iter().flat_map(|g| g.checks.iter()) {
            if let Some(pane) = c.pane.as_deref() {
                placer.put(pane, &c.at, || at_list(&w.id));
            }
        }
    }

    // Rows written since the window opened: a seat that ended in it wrote its
    // row when it did (a release line, a pass's spend). A day of slack for a
    // clock that is not the ledger's.
    let written = |updated: &str| util::epoch_of(updated) >= since - DAY;
    let tasks: Vec<crate::model::Task> = heads
        .iter()
        .filter(|h| written(&h.updated))
        .filter_map(|h| store.task(&h.id))
        .chain(archived.iter().filter(|t| written(&t.updated)).cloned())
        .collect();
    let row = |t: &crate::model::Task| {
        let list = list_of.get(&t.id).cloned();
        let project = t.project.clone().or_else(|| list.as_ref().and_then(|l| home.get(l).cloned().flatten()));
        Place { list, project }
    };
    // By id: a row can be filed under one name twice.
    let mut landed: HashSet<&str> = HashSet::new();
    for t in &tasks {
        let passes = crate::verification::passes(t);
        if passes.iter().any(|p| {
            p.state == crate::verification::State::Holds && p.decided.as_deref().is_some_and(|d| util::epoch_of(d) >= since)
        }) {
            landed.insert(&t.id);
        }
        for pass in passes {
            if let Some(pane) = pass.pane.as_deref() {
                placer.put(pane, &pass.at, || row(t));
            }
        }
    }
    let mut claims = Vec::new();
    for t in &tasks {
        for a in attempts_of(t).into_iter().filter(|a| !a.never_took() && !a.pane.is_empty()) {
            placer.put(&a.pane, &a.at, || row(t));
            claims.push(Claim { opened: util::epoch_of(&a.at), pane: a.pane, row: t.id.clone(), place: row(t) });
        }
    }
    placer.put_shared(claims);
    (placer.out, landed.len())
}

/// The report as of `now`, in the shape compound draws.
pub fn report(store: &Store, now: i64) -> Value {
    let r = reading(store, now);
    wsp_view::spend::report(&r.lines, &r.places(), r.landed, now)
}

/// `spend --json`'s inputs as of `now` (wsp-743: the daemon's `spend` reading).
pub fn reading(store: &Store, now: i64) -> wsp_view::reading::Spend {
    let today = now - now.rem_euclid(DAY);
    let since = today - (WINDOW - 1) * DAY;
    let mut lines: Vec<Line> = ledger(&store.state).into_iter().filter(|l| l.ended >= since && l.ended < today + DAY).collect();
    let (places, landed) = places(store, &lines, since);
    // A placed line goes out under its session's key, which is what `places`
    // is keyed by.
    for l in &mut lines {
        let key = session_key(&l.seat, l.ended);
        if places.contains_key(&key) {
            l.seat = key;
        }
    }
    wsp_view::reading::Spend { lines, places: places.into_iter().collect(), landed }
}

/// What `wsp spend` says of the ledger lines it could not read, if any.
fn unreadable_note(state: &Path) -> Option<String> {
    let n = crate::cmd_burn::read_ledger(state, None).1;
    (n > 0).then(|| format!("{n} unreadable ledger lines in {} are not counted (left as they are)", crate::place_super::SPENT_FILE))
}

pub fn spend(store: &Store, args: &Args) -> i32 {
    // On stderr, so `--json` stays the document compound reads.
    if let Some(note) = unreadable_note(&store.state) {
        eprintln!("{note}");
    }
    let now = util::epoch_secs();
    let r = report(store, now);
    // `initiative run` asks for this, detached: its read is answered from the
    // cache it leaves (wsp-856).
    if args.has("cache") {
        let ok = wsp_engine::initiative_run::cache_write(store, now, &r);
        wsp_engine::initiative_run::cache_release(store);
        return if ok { 0 } else { 1 };
    }
    if args.json() {
        println!("{}", serde_json::to_string_pretty(&r).unwrap_or_default());
        return 0;
    }
    let p = Paint::new();
    let money = |v: &Value| v.as_f64().map_or("—".to_string(), |d| format!("${d:.2}"));
    let t = &r["totals"];
    for (label, k) in [("today", "today"), ("7 days", "7d"), ("30 days", "30d")] {
        let s = &t[k];
        println!(
            "{:<8} {:>10}  {} sessions · {} turns · {} out · {} cache read",
            label,
            money(&s["cost"]),
            s["sessions"],
            s["turns"],
            util::count_human(s["output"].as_u64().unwrap_or(0)),
            util::count_human(s["cache_read"].as_u64().unwrap_or(0)),
        );
    }
    let rows = &r["rows"];
    println!("landed   {} rows in 30 days · {} a row", rows["landed_30d"], money(&rows["cost_per_landed_row"]));
    let projects = r["projects"].as_array().cloned().unwrap_or_default();
    if !projects.is_empty() {
        println!();
        println!("{}", p.dim(&format!("{:<24} {:>10} {:>9}", "PROJECT (30d)", "COST", "SESSIONS")));
        for pr in &projects {
            println!("{:<24} {:>10} {:>9}", pr["id"].as_str().unwrap_or(""), money(&pr["cost"]), pr["sessions"]);
        }
    }
    let u = &r["unplaced"];
    if u["sessions"].as_u64().unwrap_or(0) > 0 {
        println!(
            "unplaced: {} sessions · {} read by no row, check or governor seat · {} by one with no project",
            u["sessions"], u["no_entry"], u["no_project"]
        );
    }
    println!();
    println!("{}", p.dim(&format!("list prices read {}, from the stop ledger — ended seats only; wsp burn has the live ones · --json by day and model", crate::place_super::PRICES_READ)));
    0
}

pub const VERBS: &[crate::verbs::Verb] = &[crate::verbs::Verb {
    names: &["spend"],
    run: spend,
    help: &[crate::verbs::Help {
        section: crate::verbs::Section::Plumbing,
        order: 112,
        text: r##"  wsp spend [--json]                tokens and cost over 30 days off the stop
                                    ledger: by day and model, today/7d/30d,
                                    by project and list, and the cost per row
                                    landed (a verifier's holds) in those days"##,
    }],
}];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Group, Status, Task, Worklist};

    fn line(state: &Path, seat: &str, ended: &str, model: &str, micros: u64, output: u64) {
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new().create(true).append(true).open(state.join("spent.jsonl")).unwrap();
        let rec = json!({ "seat": seat, "ended": ended, "session_id": "s", "model": model, "turns": 3, "input": 10, "output": output, "cache_read": 1000, "cache_write": 5, "cost": micros });
        writeln!(f, "{rec}").unwrap();
    }

    /// A recorded ledger over a store of two rows in one list, one of them
    /// landed, and one seat that held nothing.
    fn fixture(tag: &str) -> (util::Isolated, Store) {
        let env = util::isolated(tag);
        let store = Store::at(env.home(), env.state());
        store.ensure_dirs().unwrap();
        for (id, log) in [
            ("m-1", "- 2026-11-02T01:00:00Z claimed by pane cpd-1\n- 2026-11-02T01:30:00Z → review\n- 2026-11-02T02:00:00Z claimed by pane cpd-2\n- 2026-11-02T02:30:00Z → review\n"),
            ("m-2", "- 2026-11-16T01:00:00Z claimed by pane cpd-3\n- 2026-11-16T01:30:00Z → review\n"),
        ] {
            let mut t = Task::new(id, id);
            t.project = Some("compounding".into());
            t.status_raw = Status::Review.as_str().into();
            t.body = format!("## Log\n{log}");
            if id == "m-1" {
                let mut p = crate::verification::Pass::opened(None, None);
                p.at = "2026-11-03T00:00:00Z".into();
                p.pane = Some("cpd-4".into());
                p.state = crate::verification::State::Holds;
                p.decided = Some("2026-11-03T00:00:00Z".into());
                crate::verification::write(&mut t, &[p]);
            }
            store.save_task(&t).unwrap();
        }
        let mut w = Worklist::new("pass-9", "pass-9");
        w.set_groups(&[Group { members: vec!["m-1".into(), "m-2".into()], ..Group::default() }]);
        store.save_worklist(&w).unwrap();
        let st = env.state();
        line(&st, "cpd-1", "2026-11-02T01:40:00Z", "claude-opus-5-5", 3_000_000, 100);
        line(&st, "cpd-2", "2026-11-02T02:40:00Z", "claude-opus-5-5", 2_000_000, 200);
        line(&st, "cpd-4", "2026-11-03T00:10:00Z", "claude-sonnet-5-5", 500_000, 50);
        line(&st, "cpd-3", "2026-11-16T01:40:00Z", "claude-sonnet-5-5", 1_000_000, 300);
        line(&st, "cpd-9", "2026-11-17T09:00:00Z", "claude-haiku-4-5", 250_000, 7);
        line(&st, "cpd-8", "2026-10-10T09:00:00Z", "claude-opus-5-5", 9_000_000, 1);
        (env, store)
    }

    const NOW: &str = "2026-11-17T12:00:00Z";

    #[test]
    fn the_report_has_every_field_of_the_shape() {
        let (_env, store) = fixture("spend-shape");
        let r = report(&store, util::epoch_of(NOW));
        for k in ["today", "currency", "daily", "totals", "projects", "lists", "rows"] {
            assert!(r.get(k).is_some(), "{k} missing: {r}");
        }
        assert_eq!((r["today"].as_str(), r["currency"].as_str()), (Some("2026-11-17"), Some("USD")));
        let daily = r["daily"].as_array().unwrap();
        assert_eq!(daily.len(), 30);
        assert_eq!((daily[0]["date"].as_str(), daily[29]["date"].as_str()), (Some("2026-10-19"), Some("2026-11-17")));
        for m in ["opus", "sonnet", "haiku", "other"] {
            for k in ["cost", "input", "output", "cache_read", "cache_write", "sessions", "turns"] {
                assert!(daily[0]["by_model"][m][k].is_number(), "daily.by_model.{m}.{k}");
            }
        }
        for t in ["today", "7d", "30d"] {
            assert!(r["totals"][t]["cost"].is_number(), "totals.{t}");
        }
        for k in ["id", "cost", "output", "sessions"] {
            assert!(r["projects"][0].get(k).is_some(), "projects[].{k}");
        }
        for k in ["slug", "project", "cost", "today", "output", "sessions"] {
            assert!(r["lists"][0].get(k).is_some(), "lists[].{k}");
        }
    }

    #[test]
    fn a_recorded_ledger_sums_by_day_model_window_project_and_list() {
        let (_env, store) = fixture("spend-sums");
        let r = report(&store, util::epoch_of(NOW));
        let day = |d: &str| r["daily"].as_array().unwrap().iter().find(|x| x["date"] == d).unwrap().clone();
        let nov2 = day("2026-11-02");
        assert_eq!(nov2["by_model"]["opus"], json!({ "cost": 5.0, "input": 20, "output": 300, "cache_read": 2000, "cache_write": 10, "sessions": 2, "turns": 6 }));
        assert_eq!(nov2["by_model"]["sonnet"]["sessions"], 0);
        assert_eq!(day("2026-11-17")["by_model"]["haiku"]["cost"].as_f64(), Some(0.25));
        let t = &r["totals"];
        assert_eq!(t["today"]["cost"].as_f64(), Some(0.25));
        assert_eq!(t["7d"]["cost"].as_f64(), Some(1.25), "the 16th and the 17th");
        assert_eq!((t["30d"]["cost"].as_f64(), t["30d"]["sessions"].as_u64()), (Some(6.75), Some(5)), "October 10th is outside: {t}");
        assert_eq!(r["projects"][0], json!({ "id": "compounding", "cost": 6.5, "output": 650, "sessions": 4 }), "the verifier's seat counts to its row");
        assert_eq!(r["projects"][1]["id"], "unplaced");
        assert_eq!(r["lists"][0], json!({ "slug": "pass-9", "project": "compounding", "cost": 6.5, "today": 0.0, "output": 650, "sessions": 4 }));
        assert_eq!(r["rows"], json!({ "landed_30d": 1, "cost_per_landed_row": 6.75 }));
    }

    /// `wsp-961`: a row archived after its seat ran keeps that session on its
    /// list and project, and what stays unplaced is counted by why.
    #[test]
    fn a_row_archived_after_its_seat_ran_is_placed_as_when_it_was_live() {
        let (_env, store) = fixture("spend-archived");
        let before = report(&store, util::epoch_of(NOW));
        for id in ["m-1", "m-2"] {
            store.archive_task(&store.task(id).unwrap()).unwrap();
            assert!(store.task(id).is_none(), "archived");
        }
        let after = report(&store, util::epoch_of(NOW));
        assert_eq!(after["lists"][0], json!({ "slug": "pass-9", "project": "compounding", "cost": 6.5, "today": 0.0, "output": 650, "sessions": 4 }));
        assert_eq!(after["unplaced"], json!({ "sessions": 1, "no_entry": 1, "no_project": 0 }));
        assert_eq!(after, before);

        // A row in no project, in no list: read, and still unplaced.
        let mut t = Task::new("m-3", "m-3");
        t.body = "## Log\n- 2026-11-17T08:00:00Z claimed by pane cpd-9\n".into();
        store.save_task(&t).unwrap();
        store.archive_task(&t).unwrap();
        let r = report(&store, util::epoch_of(NOW));
        assert_eq!(r["unplaced"], json!({ "sessions": 1, "no_entry": 0, "no_project": 1 }));
    }

    #[test]
    fn a_line_held_twice_counts_once_and_the_unreadable_lines_are_counted() {
        let env = util::isolated("spend-twice");
        let store = Store::at(env.home(), env.state());
        store.ensure_dirs().unwrap();
        let st = env.state();
        assert_eq!(unreadable_note(&st), None);
        line(&st, "cpd-1", "2026-11-17T09:00:00Z", "claude-opus-5-5", 3_000_000, 100);
        line(&st, "cpd-1", "2026-11-17T09:00:00Z", "claude-opus-5-5", 3_000_000, 100);
        // The other banking path's copy, a second later.
        line(&st, "cpd-1", "2026-11-17T09:00:01Z", "claude-opus-5-5", 3_000_000, 100);
        let mut held = std::fs::read(st.join("spent.jsonl")).unwrap();
        held.extend_from_slice(b"{\"seat\":\"cpd-2{\"seat\":\n\xff\n\n\"cost\"\n");
        std::fs::write(st.join("spent.jsonl"), held).unwrap();
        let t = report(&store, util::epoch_of(NOW))["totals"]["30d"].clone();
        assert_eq!((t["sessions"].as_u64(), t["cost"].as_f64()), (Some(1), Some(3.0)), "{t}");
        assert!(unreadable_note(&st).unwrap().starts_with("3 unreadable ledger lines"), "{:?}", unreadable_note(&st));
    }

    /// wsp-865: a line banked from a burn record that names its model is
    /// filed under that model's family; one that names none is "other".
    #[test]
    fn a_banked_line_with_a_model_is_filed_under_its_family() {
        let env = util::isolated("spend-model");
        let store = Store::at(env.home(), env.state());
        store.ensure_dirs().unwrap();
        let st = env.state();
        for (seat, model, cost) in [("cpd-1", "claude-sonnet-5-5", 2_000_000), ("cpd-2", "", 1_000_000)] {
            let dir = st.join("seats").join(seat);
            std::fs::create_dir_all(&dir).unwrap();
            let rec = json!({ "session_id": format!("s-{seat}"), "transcript": format!("/t/{seat}.jsonl"), "model": model,
                              "turns": 2, "input": 10, "output": 100, "cost": cost, "epoch": 1 });
            std::fs::write(dir.join(crate::host::BURN_FILE), rec.to_string()).unwrap();
            crate::host::bank_burn(&dir);
        }
        let r = report(&store, util::epoch_secs());
        let today = r["daily"].as_array().unwrap().last().unwrap()["by_model"].clone();
        assert_eq!((today["sonnet"]["sessions"].as_u64(), today["sonnet"]["cost"].as_f64()), (Some(1), Some(2.0)), "{today}");
        assert_eq!((today["other"]["sessions"].as_u64(), today["other"]["cost"].as_f64()), (Some(1), Some(1.0)), "{today}");
    }

    /// wsp-864: a seat's name comes round again and its burn record has no
    /// session id, so a later seat of the name erases and hides nothing.
    #[test]
    fn two_seats_of_one_name_and_no_session_id_are_two_lines_and_both_count() {
        let env = util::isolated("spend-name-again");
        let store = Store::at(env.home(), env.state());
        store.ensure_dirs().unwrap();
        let st = env.state();
        let dir = st.join("seats").join("cpd-243");
        for cost in [2_000_000, 5_000_000] {
            std::fs::create_dir_all(&dir).unwrap();
            let rec = json!({ "turns": 2, "input": 10, "output": 100, "cost": cost, "epoch": 1 });
            std::fs::write(dir.join(crate::host::BURN_FILE), rec.to_string()).unwrap();
            crate::host::bank_burn(&dir);
            // As `stop()` leaves it: the next seat of the name has a new one.
            std::fs::remove_dir_all(&dir).unwrap();
        }
        assert_eq!(std::fs::read_to_string(st.join("spent.jsonl")).unwrap().lines().count(), 2);
        let t = report(&store, util::epoch_secs())["totals"]["30d"].clone();
        assert_eq!((t["sessions"].as_u64(), t["cost"].as_f64()), (Some(2), Some(7.0)), "{t}");
    }

    /// `wsp-932`: a barrier check's seat id handed out again, days later, to
    /// another row's seat: each line counts where its own session ran.
    #[test]
    fn a_reused_seat_id_places_each_session_with_its_own_entry() {
        let env = util::isolated("spend-reused");
        let store = Store::at(env.home(), env.state());
        store.ensure_dirs().unwrap();
        let mut t = Task::new("m-2", "m-2");
        t.project = Some("other".into());
        t.body = "## Log\n- 2026-11-10T10:00:00Z claimed by pane cpd-7\n- 2026-11-10T10:40:00Z → review\n".into();
        store.save_task(&t).unwrap();
        let mut check = crate::barrier::Check::opened(None, None);
        check.at = "2026-11-02T10:00:00Z".into();
        check.pane = Some("cpd-7".into());
        let mut w = Worklist::new("early", "early");
        w.set_groups(&[Group { checks: vec![check], ..Group::default() }]);
        store.save_worklist(&w).unwrap();
        let mut w = Worklist::new("later", "later");
        w.set_groups(&[Group { members: vec!["m-2".into()], ..Group::default() }]);
        store.save_worklist(&w).unwrap();
        let st = env.state();
        line(&st, "cpd-7", "2026-11-02T10:30:00Z", "claude-opus-5-5", 1_000_000, 100);
        line(&st, "cpd-7", "2026-11-10T10:30:00Z", "claude-opus-5-5", 9_000_000, 900);
        let lists = |r: &Value| -> Vec<(String, f64)> {
            r["lists"].as_array().unwrap().iter().map(|l| (l["slug"].as_str().unwrap().to_string(), l["cost"].as_f64().unwrap())).collect()
        };
        let r = report(&store, util::epoch_of(NOW));
        assert_eq!(lists(&r), [("later".to_string(), 9.0), ("early".to_string(), 1.0)]);
        // The check's own line lost: the later seat's is not read for it.
        std::fs::remove_file(st.join("spent.jsonl")).unwrap();
        line(&st, "cpd-7", "2026-11-10T10:30:00Z", "claude-opus-5-5", 9_000_000, 900);
        assert_eq!(lists(&report(&store, util::epoch_of(NOW))), [("later".to_string(), 9.0)]);
    }

    /// The report where one seat releases a row and claims a second, and banks
    /// one line, ended after both, naming what `transcript` gives.
    fn two_rows_on_one_seat(name: &str, transcript: impl FnOnce(&Path) -> String) -> Value {
        let env = util::isolated(name);
        let store = Store::at(env.home(), env.state());
        store.ensure_dirs().unwrap();
        for (id, project, hour) in [("t-1", "first", 1), ("t-2", "second", 2)] {
            let mut t = Task::new(id, id);
            t.project = Some(project.into());
            t.body = format!("## Log\n- 2026-11-10T0{hour}:00:00Z claimed by pane cpd-7\n- 2026-11-10T0{hour}:30:00Z released after 30m · ran opus-5-5/high · 3 turns · 1M cache 1k in 1k out\n");
            store.save_task(&t).unwrap();
        }
        let line = json!({ "seat": "cpd-7", "ended": "2026-11-10T03:00:00Z", "session_id": "", "transcript": transcript(&env.state()), "cost": 2_000_000 });
        std::fs::write(env.state().join(crate::place_super::SPENT_FILE), format!("{line}\n")).unwrap();
        report(&store, util::epoch_of(NOW))
    }

    /// `wsp-1039`: the line names no transcript, so the session is the later
    /// row's.
    #[test]
    fn a_session_two_rows_shared_is_placed_on_the_later_claim() {
        let r = two_rows_on_one_seat("spend-two-rows", |_| String::new());
        assert_eq!(r["unplaced"]["sessions"], 0, "{r}");
        assert_eq!(r["projects"], json!([{ "id": "second", "cost": 2.0, "output": 0, "sessions": 1 }]));
    }

    /// A transcript says the session began before either claim: it is neither
    /// row's, and the shared placing leaves it so.
    #[test]
    fn a_session_begun_before_both_claims_stays_unplaced() {
        let r = two_rows_on_one_seat("spend-two-rows-begun-before", |dir| {
            let path = dir.join("begun-before.jsonl");
            std::fs::write(&path, "{\"timestamp\":\"2026-11-10T00:30:00Z\"}\n").unwrap();
            path.display().to_string()
        });
        assert_eq!(r["unplaced"]["sessions"], 1, "{r}");
    }

    #[test]
    fn nothing_landed_is_a_null_cost_per_row_and_an_empty_ledger_is_zeros() {
        let env = util::isolated("spend-empty");
        let store = Store::at(env.home(), env.state());
        store.ensure_dirs().unwrap();
        let r = report(&store, util::epoch_of(NOW));
        assert_eq!(r["rows"], json!({ "landed_30d": 0, "cost_per_landed_row": null }));
        assert_eq!(r["totals"]["30d"]["sessions"], 0);
        assert_eq!(r["daily"].as_array().unwrap().len(), 30);
        assert!(r["projects"].as_array().unwrap().is_empty());
    }
}
