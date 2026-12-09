//! The running half of the timing retro (`wsp-472`): the trigger when a list
//! clears, the three verbs the retro seat files through, `retro.html` and
//! `retro.json` beside the other reports, and the line in `wsp yours`.

use serde_json::{json, Value};

use crate::cmd_report::{esc, write};
use crate::retro_yours::{arr, state, FILE};
use crate::model::{Status, Task, Worklist};
use crate::retro::{self, Figures, MAX_NEW};
use crate::record_workspace;
use crate::retro_series as series;
use crate::store::Store;
use crate::util;
use crate::base::args::Args;

fn save(store: &Store, w: &Worklist, s: &Value, note: &str) -> Result<(), String> {
    write(&w.id, FILE, &serde_json::to_string_pretty(s).unwrap_or_default(), note)?;
    write(&w.id, "retro.html", &html(store, w, s), note)?;
    Ok(())
}

fn mins(s: i64) -> String {
    format!("{}m", (s.max(0) + 30) / 60)
}

/// `retro.html`: where the wall went against the baseline, each cause linked
/// to its row, the defects apart from the questions waiting for the person.
pub fn html(_store: &Store, w: &Worklist, s: &Value) -> String {
    let mut b = format!("<h1>Retro · {}</h1><p>{}</p>", esc(&w.id), esc(&w.title));
    b.push_str("<p class=\"dim\">Time and cost are in <a href=\"effort.html\">effort.html</a>; the work in <a href=\"work.html\">work.html</a>.</p>");
    // A baseline list with no bucket figures (an older `effort.json`) has no figure.
    let base: Vec<&Value> = arr(s, "baseline").iter().filter(|f| f["buckets"].as_object().is_some_and(|o| o.values().filter_map(Value::as_i64).sum::<i64>() > 0)).collect();
    // Where a person parked or held the list, the wall without the park and the
    // hold beside the full one: a retro attributes that, not a night off
    // (`compounding-464`, `wsp-925`).
    if let Some(cut) = s["cut_at"].as_str().filter(|_| s["still_running"] == true) {
        b.push_str(&format!("<p>Still running, cut at {}: the wall is partial, from the list's start (the first spawn where none is recorded) to the cut, not to a last pass.</p>", esc(cut)));
    }
    let (parked, held) = (s["parked"].as_i64().unwrap_or(0), s["held"].as_i64().unwrap_or(0));
    if let Some(wall) = s["wall"].as_i64().filter(|_| parked > 0 || held > 0) {
        let less = match (parked > 0, held > 0) {
            (true, true) => format!("the {} a person parked the list and the {} a person held it", mins(parked), mins(held)),
            (true, false) => format!("the {} a person parked the list", mins(parked)),
            _ => format!("the {} a person held the list", mins(held)),
        };
        let holds: Vec<String> = arr(s, "held_by").iter().map(|h| format!("{} ({})", esc(h["why"].as_str().unwrap_or("")), mins(h["seconds"].as_i64().unwrap_or(0)))).collect();
        let by = if holds.is_empty() { String::new() } else { format!(" Held: {}.", holds.join("; ")) };
        b.push_str(&format!("<p>Wall {}; without {less}, {}.{by}</p>", mins(wall), mins((wall - parked - held).max(0))));
    }
    b.push_str("<h2>Where the time went</h2><table><thead><tr><th>bucket</th><th>this list</th><th>baseline</th><th>ratio</th></tr></thead><tbody>");
    for (name, secs) in s["buckets"].as_object().into_iter().flatten() {
        let secs = secs.as_i64().unwrap_or(0);
        let others: Vec<i64> = base.iter().filter_map(|f| f["buckets"][name].as_i64()).collect();
        let avg = if others.is_empty() { None } else { Some(others.iter().sum::<i64>() / others.len() as i64) };
        let ratio = match avg {
            Some(a) if a > 0 => format!("{:.1}×", secs as f64 / a as f64),
            _ => if avg.is_none() { "no figure".into() } else { "—".into() },
        };
        b.push_str(&format!(
            "<tr><td>{}</td><td>{}</td><td>{}</td><td>{ratio}</td></tr>",
            esc(name),
            mins(secs),
            avg.map(mins).unwrap_or_else(|| "no figure".into())
        ));
    }
    b.push_str("</tbody></table>");
    let filed = arr(s, "filed");
    let row = |f: &Value| {
        format!(
            "<tr><td>{}</td><td><a href=\"wsp:{}\">{}</a></td><td>{}</td></tr>",
            esc(f["cause"].as_str().unwrap_or("")),
            esc(f["row"].as_str().unwrap_or("")),
            esc(f["row"].as_str().unwrap_or("")),
            esc(f["list"].as_str().unwrap_or(""))
        )
    };
    for (kind, head) in [("defect", "Defects"), ("question", "Questions waiting for the person")] {
        let mine: Vec<&Value> = filed.iter().filter(|f| f["kind"] == kind).collect();
        b.push_str(&format!("<h2>{head}</h2>"));
        if mine.is_empty() {
            b.push_str("<p>None.</p>");
        } else {
            b.push_str("<table><thead><tr><th>cause</th><th>row</th><th>list</th></tr></thead><tbody>");
            for f in mine {
                b.push_str(&row(f));
            }
            b.push_str("</tbody></table>");
        }
    }
    let notes = arr(s, "notes");
    if !notes.is_empty() {
        b.push_str("<h2>Noted on existing rows</h2><ul>");
        for n in notes {
            b.push_str(&format!("<li><a href=\"wsp:{0}\">{0}</a> — {1}</li>", esc(n["row"].as_str().unwrap_or("")), esc(n["text"].as_str().unwrap_or(""))));
        }
        b.push_str("</ul>");
    }
    if let Some(t) = s["summary"].as_str() {
        // A seat that handed `done` JSON still gets its summary shown as text.
        let text = serde_json::from_str::<Value>(t).ok().and_then(|v| v["summary"].as_str().map(str::to_string)).unwrap_or_else(|| t.to_string());
        let by = s["done_by"].as_str().map(|b| format!("<p class=\"dim\">Written by {}.</p>", esc(b))).unwrap_or_default();
        b.push_str(&format!("<h2>Summary</h2>{by}<pre>{}</pre>", esc(&text)));
    } else {
        b.push_str("<p class=\"dim\">The retro seat has not finished.</p>");
    }
    b
}

/// The project a retro of `w` is filed under: the list's home, and for a list
/// whose members share no project (rows in `wsp` and `wsp-hub`, so no home) the
/// project most of its members stand in — the first member's on a tie. A row
/// with no project is in the inbox, where no seat can start (`wsp-1174`).
fn filing_project(store: &Store, w: &Worklist) -> Option<String> {
    if let Some(h) = crate::worklist::home(store, w) {
        return Some(h.project);
    }
    let archive = std::cell::OnceCell::new();
    let mut count: Vec<(String, usize)> = Vec::new();
    for m in w.groups().iter().flat_map(|g| g.members.clone()) {
        let t = store.task(&m).or_else(|| archive.get_or_init(|| store.archived_tasks()).iter().rev().find(|t| t.id == m).cloned());
        let Some(p) = t.and_then(|t| t.project) else { continue };
        match count.iter_mut().find(|(q, _)| *q == p) {
            Some((_, n)) => *n += 1,
            None => count.push((p, 1)),
        }
    }
    let top = count.iter().map(|(_, n)| *n).max()?;
    count.into_iter().find(|(_, n)| *n == top).map(|(p, _)| p)
}

/// A row for the retro seat to sit on: its packet is the row's overview.
///
/// It is filed where the list's members are (`wsp-1226`, [`record_workspace`]),
/// and its log says which workspace and why.
fn seat_row(store: &Store, w: &Worklist, effort: &Value, ws: &record_workspace::Derived) -> Result<Task, String> {
    let project = filing_project(store, w);
    let id = crate::cmd_task::new_row_id(store, project.as_deref(), &ws.workspace, None).map_err(|e| format!("cannot allocate id: {e}"))?;
    let mut t = Task::new(&format!("Timing retro of {}", w.id), &id);
    t.project = project.clone();
    t.workspace = ws.workspace.clone();
    t.log(&format!("filed in {}: {}", ws.workspace, ws.why));
    // The tag a project's `light:` can name: a retro builds nothing (`wsp-601`).
    t.tags = vec!["retro".into()];
    if project.is_none() {
        t.status_raw = "inbox".into();
    }
    crate::model::set_section_in(&mut t.body, "Overview", retro::packet_of(store, w, effort).trim());
    store.save_task(&t).map_err(|e| format!("write failed: {e}"))?;
    store.log_event("task-added", json!({ "id": t.id, "project": t.project, "title": t.title }));
    Ok(t)
}

/// The wall figures `retro.html`'s wall line reads back from `retro.json`.
fn set_wall(s: &mut Value, f: &Figures) {
    s["wall"] = json!(f.wall);
    s["parked"] = json!(f.parked);
    s["held"] = json!(f.held);
    s["held_by"] = json!(f.held_by.iter().map(|(why, secs)| json!({ "why": why, "seconds": secs })).collect::<Vec<_>>());
}

/// Start a retro seat over `w`: a row carrying the packet, a record on the
/// list so a clear has one, the evidence file, and the row placed on a retros
/// list of its own — which the run starts; nothing is spawned here (`wsp-558`).
/// `by_hand` skips the guards (and the one-per-clear record) but not the evidence.
pub fn start(store: &Store, w: &Worklist, by_hand: bool) -> Result<String, String> {
    start_in(store, w, by_hand, None)
}

/// [`start`], with the person's `--workspace` word when they gave one.
pub fn start_in(store: &Store, w: &Worklist, by_hand: bool, workspace: Option<&str>) -> Result<String, String> {
    // One reading for the guards, the packet, the record and the list's own
    // `effort.json`. A hand may have cleared the list with no last
    // pass to write that file after, so it is written here, retro or none
    // (`wsp-852`).
    let effort = crate::cmd_report::effort(store, w, None);
    if crate::outputs::declared(w).iter().any(|o| o.name == "effort") {
        if let Err(why) = crate::cmd_report::write_effort_of(&w.id, &effort, "effort report, at the retro") {
            store.log_event("effort-not-written", json!({ "list": w.id, "why": why }));
        }
    }
    if !by_hand {
        retro::eligible_by(store, w, &effort)?;
    }
    let ws = record_workspace::derived(store, w, workspace)?;
    let t = seat_row(store, w, &effort, &ws)?;
    let on = crate::retro_series::place_retro(store, &t.id, t.project.as_deref(), &ws.workspace)?;
    let mut w = store.worklist(&w.id).unwrap_or_else(|| w.clone());
    w.retro = Some((util::now_iso(), t.id.clone()));
    w.log(&format!("timing retro — {} on {on} {}", t.id, if by_hand { "by hand" } else { "at the clear" }));
    store.save_worklist(&w).map_err(|e| format!("write failed: {e}"))?;
    let f = Figures::of(&retro::with_log_wall(store, &w, &effort));
    let mut s = match state(&w.id) {
        Value::Object(o) => Value::Object(o),
        _ => json!({ "filed": [], "notes": [] }),
    };
    s["list"] = json!(w.id);
    s["row"] = json!(t.id);
    s["retros"] = json!(on);
    s["started"] = json!(util::now_iso());
    set_wall(&mut s, &f);
    // A list still running has a partial wall, to the cut (`wsp-628`).
    s["still_running"] = json!(f.cut_at.is_some());
    s["cut_at"] = json!(f.cut_at);
    s["rows"] = json!(f.rows);
    s["buckets"] = json!(f.buckets.iter().map(|(k, v)| (k.clone(), json!(v))).collect::<serde_json::Map<String, Value>>());
    s["baseline"] = json!(retro::baseline(store, &w).iter().map(|b| json!({ "list": b.list, "wall": b.wall, "buckets": b.buckets.iter().map(|(k, v)| (k.clone(), json!(v))).collect::<serde_json::Map<String, Value>>() })).collect::<Vec<_>>());
    s["done"] = json!(false);
    s["summary"] = Value::Null;
    save(store, &w, &s, "timing retro started")?;
    store.log_event("retro-started", json!({ "list": w.id, "row": t.id, "retros": on, "by_hand": by_hand }));
    Ok(t.id)
}

/// The retro of record on a list, as text: row, seat, state, the `done` text and
/// the outputs. Reads only.
pub fn show_text(store: &Store, w: &Worklist) -> String {
    let s = state(&w.id);
    let Some((_, row)) = w.retro.clone() else {
        return format!("{}: no retro has run — `wsp retro start {}` starts one\n", w.id, w.id);
    };
    let t = store.task(&row);
    let seat = store
        .claims()
        .get(&row)
        .and_then(|c| c["pane"].as_str().or_else(|| c["seat"].as_str()).map(str::to_string))
        .unwrap_or_else(|| "—".into());
    let mut o = format!(
        "{} retro: {row} · seat {seat} · {} · on {}\n",
        w.id,
        t.as_ref().map(|t| t.status_raw.clone()).unwrap_or_else(|| "no row".into()),
        s["retros"].as_str().unwrap_or("—")
    );
    if s["done"] == true {
        o.push_str(&format!("done {}{}\n\n{}\n", s["finished"].as_str().unwrap_or(""), s["done_by"].as_str().map(|b| format!(" by {b}")).unwrap_or_default(), s["summary"].as_str().unwrap_or("").trim()));
    } else {
        o.push_str("not done: the retro seat has not recorded its `done`\n");
    }
    for f in arr(&s, "filed") {
        o.push_str(&format!("filed {} on {}\n", f["row"].as_str().unwrap_or("—"), f["list"].as_str().unwrap_or("—")));
    }
    let d = crate::cmd_report::dir(&w.id);
    for name in [FILE, "retro.html"] {
        if d.join(name).is_file() {
            o.push_str(&format!("output {}\n", d.join(name).display()));
        }
    }
    o
}

/// `wsp retro <list>` and `wsp retro show <list>`: print the retro, start nothing.
pub fn show(store: &Store, slug: &str) -> i32 {
    let Some(w) = store.worklist(slug) else { return fail(&format!("no list `{slug}`")) };
    print!("{}", show_text(store, &w));
    0
}

/// `wsp retro recorded <list>`: exit 0 only when the list's retro has recorded
/// its `done`. A read that writes nothing, so a barrier can re-run it as the
/// retro row's check (`wsp retro done` cannot be re-run: the retro is no longer
/// running and its FILE is in the member's tree, not the trunk's).
pub fn recorded(store: &Store, slug: &str) -> i32 {
    let Some(w) = store.worklist(slug) else { return fail(&format!("no list `{slug}`")) };
    if w.retro.is_some() && state(&w.id)["done"] == true {
        println!("{} retro recorded", w.id);
        return 0;
    }
    fail(&format!("{} has no retro recorded — `wsp retro show {}` reads where it stands", w.id, w.id))
}

/// Why a hand start is refused, if it is: from a verifier seat, or while the
/// list's retro row is still open or at review and not named as replaced.
pub fn start_refusal(store: &Store, w: &Worklist, replaces: Option<&str>, seat: Option<&str>) -> Option<String> {
    if let Some(seat) = seat {
        if let Some(member) = crate::verification::seats(&store.tasks()).get(seat) {
            return Some(format!("a verifier seat is read-only (it verifies {member}); `wsp retro {}` shows the retro without starting one", w.id));
        }
    }
    let (_, row) = w.retro.clone()?;
    let t = store.task(&row)?;
    if t.status() != Status::Done && replaces != Some(row.as_str()) {
        return Some(format!(
            "{}'s retro {row} is still {} — `wsp retro {}` shows it; to start another over it, `wsp retro start {} --replaces {row}`",
            w.id, t.status_raw, w.id, w.id
        ));
    }
    None
}

/// `wsp retro start <list> [--replaces ROW]`.
pub fn start_by_hand(store: &Store, args: &Args) -> i32 {
    let Some(w) = args.rest.get(1).and_then(|s| store.worklist(s)) else {
        return fail(&format!("no list `{}`", args.rest.get(1).map(String::as_str).unwrap_or("")));
    };
    let replaces = args.get("replaces");
    if let Some(why) = start_refusal(store, &w, replaces.as_deref(), crate::place::my_pane().as_deref()) {
        return fail(&why);
    }
    match start_in(store, &w, true, args.get("workspace").as_deref()) {
        Ok(row) => {
            println!("{} retro started on {row}", w.id);
            0
        }
        Err(e) => fail(&e),
    }
}

/// When a list clears: a retro if the guards pass. Quiet when they do not.
pub fn at_clear(store: &Store, w: &Worklist) {
    let Some(w) = store.worklist(&w.id) else { return };
    if w.is_cancelled() {
        return;
    }
    if let Err(why) = start(store, &w, false) {
        store.log_event("retro-skipped", json!({ "list": w.id, "why": why }));
    }
}

fn read(path: &str) -> Result<String, String> {
    use std::io::Read;
    let mut s = String::new();
    if path == "-" {
        std::io::stdin().read_to_string(&mut s).map_err(|e| e.to_string())?;
    } else {
        s = std::fs::read_to_string(path).map_err(|e| format!("cannot read {path}: {e}"))?;
    }
    Ok(s)
}

fn words(t: &str) -> std::collections::BTreeSet<String> {
    t.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| w.len() > 2).map(str::to_string).collect()
}

/// The open row whose title the new one is too close to, if any.
fn near_duplicate(store: &Store, title: &str) -> Option<(String, String)> {
    let a = words(title);
    if a.is_empty() {
        return None;
    }
    store.tasks().into_iter().filter(|t| t.status() != Status::Done).find_map(|t| {
        let b = words(&t.title);
        let both = a.intersection(&b).count() as f64;
        let any = a.union(&b).count() as f64;
        (any > 0.0 && both / any >= 0.6).then(|| (t.id.clone(), t.title.clone()))
    })
}

/// The source a retro refusal comes from: a landed row that touched these is
/// one the installed build may predate (`compounding-622`).
const RETRO_SRC: &[&str] = &["src/retro_run.rs", "src/retro.rs"];

fn fail(msg: &str) -> i32 {
    eprintln!("wsp: {msg}");
    1
}

/// The retro row of record: `s["row"]` as it is called now, else the list's
/// `retro:` line (`wsp-897`).
///
/// The seam is here, in the verbs, not on the renumber paths. Every renumber
/// goes through [`Store::rename_tasks`] and lands in `ids.json`, but only
/// `wsp mv` also rewrites `retro.json` (`retro_yours::follow_renames`,
/// `wsp-351`): the hub door's `make_way` (a private row giving its id up to a
/// shared one, which is how wsp-528 became wsp-558 and wsp-556 wsp-559), the
/// hub retiring a row, `wsp migrate` and `wsp publish` do not, and the record
/// kept the old id while the list's `retro:` line said the new one. Reading the
/// stored id through `ids.json` holds whichever path renamed it.
///
/// One hop, as [`Store::task_now`]. A retired id a task is filed under again
/// (`make_way` gives the old id to the arriving row) stays itself unless the
/// list's `retro:` line names the id it became.
fn row_of_record(store: &Store, w: &Worklist, s: &Value) -> Option<String> {
    let line = w.retro.as_ref().map(|(_, r)| r.clone());
    let Some(r) = s["row"].as_str().filter(|r| !r.is_empty()) else { return line };
    match store.renamed_ids().get(r) {
        Some(now) if line.as_deref() == Some(now.as_str()) || store.task(r).is_none() => Some(now.clone()),
        _ => Some(r.to_string()),
    }
}

/// Whether `id`, as written in the record, names `row` now: itself, or an id
/// `ids.json` says became it. The 5-row cap counts a run's rows by this, so a
/// row filed before a renumber still counts against the run after it.
fn names(renamed: &std::collections::BTreeMap<String, String>, id: &str, row: &str) -> bool {
    !row.is_empty() && (id == row || renamed.get(id).is_some_and(|now| now == row))
}

/// How many rows the run on `row` has filed, counting those filed under an id
/// the row had before a renumber.
fn filed_by(store: &Store, s: &Value, row: &str) -> usize {
    let renamed = store.renamed_ids();
    arr(s, "filed").iter().filter(|f| names(&renamed, f["run"].as_str().unwrap_or(""), row)).count()
}

/// Why the caller may not write `w`'s retro, if it may not: its seat is bound
/// to a row that is not the retro row of record ([`row_of_record`]). A hand outside
/// any seat, or in a pane bound to no row, is let through (`wsp-626`). Pure
/// over the bindings and the pane, so each caller is proved without an
/// environment.
pub fn wrong_seat(store: &Store, w: &Worklist, s: &Value, pane: Option<&str>) -> Option<String> {
    let pane = pane.filter(|p| !p.is_empty())?;
    let mine = store.bindings().get(pane).and_then(|b| b["task_id"].as_str()).filter(|t| !t.is_empty()).map(str::to_string)?;
    let record = row_of_record(store, w, s);
    if record.as_deref() == Some(mine.as_str()) {
        return None;
    }
    let of = store.worklists().into_iter().find(|l| l.retro.as_ref().is_some_and(|(_, r)| *r == mine));
    let who = match of {
        Some(l) => format!("you are the retro of {} ({mine})", l.id),
        None => format!("you are on {mine}, which is not a retro row"),
    };
    Some(format!("{who}; this is {}'s, whose retro is {} — a retro seat writes only its own list's retro", w.id, record.as_deref().unwrap_or("not on a row")))
}

/// Who is running the verb: its pane, when it is in one.
fn caller_pane() -> Option<String> {
    crate::place::my_pane()
}

/// The seat that recorded a `done`, as `retro show` and `retro.html` say it:
/// the pane, else a hand.
fn writer(store: &Store) -> String {
    match caller_pane().filter(|p| !p.is_empty()) {
        Some(p) => match store.bindings().get(&p).and_then(|b| b["task_id"].as_str()) {
            Some(row) => format!("{p} on {row}"),
            None => p,
        },
        None => "a hand outside any seat".into(),
    }
}

fn list_of(store: &Store, args: &Args) -> Result<(Worklist, Value), i32> {
    let Some(slug) = args.rest.get(1) else {
        eprintln!("usage:\n{}", retro::SYNTAX);
        return Err(2);
    };
    let Some(w) = store.worklist(slug) else { return Err(fail(&format!("no list `{slug}`"))) };
    let mut s = state(&w.id);
    if s.is_null() || (s["done"] == true && !sent_back(store, &w, &s)) {
        return Err(fail(&crate::stale::refusal(store, &format!("{} has no retro running — `wsp retro show {}` reads the one that ran, `wsp retro start {}` starts one", w.id, w.id, w.id), RETRO_SRC)));
    }
    if let Some(why) = wrong_seat(store, &w, &s, caller_pane().as_deref()) {
        return Err(fail(&crate::stale::refusal(store, &why, RETRO_SRC)));
    }
    // The record heals at its next write: `row` names the row as it is now.
    if let Some(now) = row_of_record(store, &w, &s) {
        s["row"] = json!(now);
    }
    Ok((w, s))
}

pub fn file(store: &Store, args: &Args) -> i32 {
    let (w, mut s) = match list_of(store, args) {
        Ok(x) => x,
        Err(c) => return c,
    };
    let (defect, strategic) = (args.has("defect"), args.has("strategic"));
    if defect == strategic {
        return fail("say --defect or --strategic, one of them");
    }
    // A question is filed from its evidence and its `--ask`; `--fix` and
    // `--done-when` belong to a defect. Refused before anything is filed: read
    // after the row was written, they were dropped and the command exited 2
    // with the row already on the ask list.
    if strategic {
        let stray: Vec<&str> = ["fix", "done-when"].into_iter().filter(|f| args.has(f)).collect();
        if !stray.is_empty() {
            let named = stray.iter().map(|f| format!("--{f}")).collect::<Vec<_>>().join(" and ");
            return fail(&format!("{named} {} for a --defect; a --strategic question takes --evidence and --ask, so nothing was filed", if stray.len() > 1 { "are" } else { "is" }));
        }
    }
    let Some(title) = args.get("title") else { return fail("--title is needed") };
    let run = s["row"].as_str().unwrap_or("").to_string();
    let this_run = filed_by(store, &s, &run);
    if this_run >= MAX_NEW {
        return fail(&format!("{MAX_NEW} rows filed already — a retro files at most {MAX_NEW}. List the rest in your summary (`wsp retro done`)"));
    }
    if let Some((id, t)) = near_duplicate(store, &title) {
        return fail(&format!("`{title}` is too close to the open row {id} ({t}) — add what you found with `wsp retro note {} {id} FILE` instead", w.id));
    }
    let get = |flag: &str| -> Result<String, i32> {
        let p = args.get(flag).ok_or_else(|| fail(&format!("--{flag} FILE is needed")))?;
        read(&p).map_err(|e| fail(&e))
    };
    let project = filing_project(store, &w);
    // Where the retro row is, unless the person says otherwise: a defect is
    // derived from the retro, which is derived from the list's members.
    let ws = match args.get("workspace") {
        Some(_) => record_workspace::derived(store, &w, args.get("workspace").as_deref()),
        None => Ok(match store.task(&run) {
            Some(t) => record_workspace::Derived { why: format!("filed from the retro {run}"), workspace: t.workspace },
            None => record_workspace::of_members(store, &w),
        }),
    };
    let ws = match ws {
        Ok(ws) => ws,
        Err(e) => return fail(&e),
    };
    let made = if defect {
        let (e, f, d) = match (get("evidence"), get("fix"), get("done-when")) {
            (Ok(e), Ok(f), Ok(d)) => (e, f, d),
            (Err(c), _, _) | (_, Err(c), _) | (_, _, Err(c)) => return c,
        };
        // A fix that names another project's files is filed there, not here
        // (compounding-613): seated in the wrong tree, it is worked and thrown away.
        if let Some(p) = project.as_deref() {
            let mut named = Vec::new();
            crate::model::paths_in(&format!("{f}\n{e}"), &mut named);
            if let Some(other) = crate::resolve::Index::new(store.projects()).elsewhere(p, &named) {
                return fail(&crate::resolve::wrong_project(p, &other));
            }
        }
        series::file_defect(store, &title, &e, &f, &d, project.as_deref(), &ws.workspace).map(|id| (id, series::DEFECTS))
    } else {
        let (e, a) = match (get("evidence"), get("ask")) {
            (Ok(e), Ok(a)) => (e, a),
            (Err(c), _) | (_, Err(c)) => return c,
        };
        let ask: Value = match serde_json::from_str(&a) {
            Ok(v) => v,
            Err(e) => return fail(&format!("--ask is not JSON: {e}")),
        };
        series::file_question(store, &title, &e, &ask, project.as_deref(), &ws.workspace).map(|id| (id, series::QUESTIONS))
    };
    match made {
        Ok((id, series_name)) => {
            let _ = series::add_note(store, &id, &format!("filed in {}: {}", ws.workspace, ws.why));
            let list = store.worklists().into_iter().find(|l| l.groups().iter().any(|g| g.members.contains(&id))).map(|l| l.id).unwrap_or_else(|| series_name.to_string());
            let mut f = arr(&s, "filed").to_vec();
            f.push(json!({ "kind": if defect { "defect" } else { "question" }, "row": id, "list": list, "cause": title, "run": run }));
            s["filed"] = json!(f);
            if let Err(e) = save(store, &w, &s, "timing retro filed a row") {
                return fail(&e);
            }
            println!("{id} filed on {list} ({} of {MAX_NEW})", this_run + 1);
            0
        }
        Err(e) => fail(&e),
    }
}

pub fn note(store: &Store, args: &Args) -> i32 {
    let (w, mut s) = match list_of(store, args) {
        Ok(x) => x,
        Err(c) => return c,
    };
    let (Some(row), Some(path)) = (args.rest.get(2), args.rest.get(3)) else {
        eprintln!("usage: wsp retro note <list> <row> FILE");
        return 2;
    };
    let text = match read(path) {
        Ok(t) => t,
        Err(e) => return fail(&e),
    };
    if let Err(e) = series::add_note(store, row, &format!("timing retro of {}: {}", w.id, text.trim())) {
        return fail(&e);
    }
    let mut n = arr(&s, "notes").to_vec();
    n.push(json!({ "row": row, "text": text.trim() }));
    s["notes"] = json!(n);
    if let Err(e) = save(store, &w, &s, "timing retro noted a row") {
        return fail(&e);
    }
    println!("{row} noted");
    0
}

/// Whether a retro record has `done` recorded but its row is open again: the
/// verifier sent it back. `file`, `note` and `done` all take this path, so a
/// row sent back may add to its record and record `done` again.
fn sent_back(store: &Store, w: &Worklist, s: &Value) -> bool {
    s["done"] == true && row_of_record(store, w, s).and_then(|r| store.task(&r)).is_some_and(|t| !matches!(t.status(), Status::Review | Status::Done))
}

/// Why a withdraw is refused: the caller's pane is bound to the retro row
/// itself. Pure over the bindings and the pane.
pub fn own_withdraw(store: &Store, row: &str, pane: Option<&str>) -> Option<String> {
    let pane = pane.filter(|p| !p.is_empty())?;
    let mine = store.bindings().get(pane).and_then(|b| b["task_id"].as_str().map(str::to_string))?;
    (mine == row).then(|| format!("you are the retro seat {row}; a `done` is withdrawn by the verifier or the coordinator, not by the seat that wrote it"))
}

/// `wsp retro withdraw <list> [--notes]`: takes a wrongly written `done` (its
/// summary, time and writer) off the record and opens the retro row again, on
/// the verifier's or the coordinator's say — so it is refused to the retro
/// row's own seat. `--notes` also drops the record's list of notes; the text
/// already added to those rows stays on them. What was filed stays filed.
pub fn withdraw(store: &Store, args: &Args) -> i32 {
    let Some(slug) = args.rest.get(1) else {
        eprintln!("usage: wsp retro withdraw <list> [--notes]");
        return 2;
    };
    let Some(w) = store.worklist(slug) else { return fail(&format!("no list `{slug}`")) };
    let mut s = state(&w.id);
    if s.is_null() || s["done"] != true {
        return fail(&format!("{} has no recorded `done` to withdraw — `wsp retro show {}` reads the record", w.id, w.id));
    }
    let row = row_of_record(store, &w, &s).unwrap_or_default();
    if let Some(why) = own_withdraw(store, &row, caller_pane().as_deref()) {
        return fail(&why);
    }
    let was = s["done_by"].as_str().unwrap_or("").to_string();
    if let Some(o) = s.as_object_mut() {
        for k in ["done", "summary", "finished", "done_by"] {
            o.remove(k);
        }
        if args.has("notes") {
            o.remove("notes");
        }
    }
    if let Err(e) = save(store, &w, &s, "timing retro done withdrawn") {
        return fail(&e);
    }
    if let Some(mut t) = store.task(&row) {
        if matches!(t.status(), Status::Review | Status::Done) {
            t.status_raw = "doing".into();
        }
        t.log("retro done withdrawn");
        let _ = store.save_task(&t);
    }
    store.log_event("retro-withdrawn", json!({ "list": w.id, "by": writer(store), "was": was }));
    println!("{} retro done withdrawn{}; {row} is open again", w.id, if args.has("notes") { " with its notes" } else { "" });
    0
}

pub fn done(store: &Store, args: &Args) -> i32 {
    // A retro row sent back after its `done` (open again, not at review or
    // done) records `done` again: `list_of` lets it through.
    let (w, mut s) = match list_of(store, args) {
        Ok(x) => x,
        Err(c) => return c,
    };
    let Some(path) = args.rest.get(2) else {
        eprintln!("usage: wsp retro done <list> FILE");
        return 2;
    };
    let text = match read(path) {
        Ok(t) => t,
        Err(e) => return fail(&e),
    };
    let none = arr(&s, "filed").is_empty() && arr(&s, "notes").is_empty();
    if text.trim().is_empty() || (none && !text.to_lowercase().contains("nothing")) {
        return fail("you filed and noted nothing — say so in the summary (\"nothing to file, because …\")");
    }
    s["summary"] = json!(text.trim());
    s["done"] = json!(true);
    s["finished"] = json!(util::now_iso());
    s["done_by"] = json!(writer(store));
    if let Err(e) = save(store, &w, &s, "timing retro finished") {
        return fail(&e);
    }
    if let Some(mut t) = row_of_record(store, &w, &s).and_then(|r| store.task(&r)) {
        t.status_raw = "review".into();
        t.log("retro done");
        let _ = store.save_task(&t);
    }
    store.log_event("retro-done", json!({ "list": w.id }));
    println!("{} retro recorded", w.id);
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd_report::dir;

    fn put(dirp: &std::path::Path, name: &str, text: &str) -> String {
        let p = dirp.join(name);
        std::fs::write(&p, text).unwrap();
        p.to_string_lossy().into_owned()
    }

    /// compounding-613: a defect whose fix names files that are another project's
    /// is refused at filing, naming that project; one naming its own files files.
    #[test]
    fn a_defect_whose_fix_is_another_projects_source_is_refused_naming_it() {
        let (env, store) = crate::testkit::isolated_store("retro-wrong-project");
        let (a, b) = (env.path("a-root"), env.path("b-root"));
        crate::testkit::repo_at(&a, &[("lean/store.rs", "")], "a: first");
        crate::testkit::repo_at(&b, &[("src/retro_run.rs", "")], "b: first");
        for (id, root) in [("a", &a), ("b", &b)] {
            let mut p = crate::model::Project::new(id);
            p.roots = vec![root.display().to_string()];
            store.save_project(&p).unwrap();
        }
        let mut w = Worklist::new("l", "A list");
        w.project = Some("a".into());
        w.body = "## Groups\n\n1. a-1\n".into();
        let mut t = Task::new("row", "a-1");
        t.status_raw = "done".into();
        t.project = Some("a".into());
        store.save_task(&t).unwrap();
        store.save_worklist(&w).unwrap();
        let seat = start(&store, &w, true).unwrap();
        assert!(store.task(&seat).is_some());

        let tmp = env.home().join("scratch");
        std::fs::create_dir_all(&tmp).unwrap();
        let args = |flags: &[(&str, &str)]| Args::synth("retro", &["file", "l"], flags);
        let ev = put(&tmp, "ev", "a wait of 378 s");
        let dw = put(&tmp, "dw", "refused at filing");
        let elsewhere = put(&tmp, "fx-b", "change `src/retro_run.rs` to check the filing project");
        let own = put(&tmp, "fx-a", "change `lean/store.rs` to say so");
        let before = store.tasks().len();
        let code = file(&store, &args(&[("defect", ""), ("title", "A fix in b's tree"), ("evidence", &ev), ("fix", &elsewhere), ("done-when", &dw)]));
        assert_eq!(code, 1, "refused");
        assert_eq!(store.tasks().len(), before, "nothing is filed");
        assert_eq!(
            crate::resolve::Index::new(store.projects()).elsewhere("a", &["src/retro_run.rs".into()]).as_deref(),
            Some("b"),
            "the sentence names the project to use"
        );
        assert!(crate::resolve::wrong_project("a", "b").contains("-p b"));
        let code = file(&store, &args(&[("defect", ""), ("title", "A fix in a's tree"), ("evidence", &ev), ("fix", &own), ("done-when", &dw)]));
        assert_eq!(code, 0, "its own files file");
    }

    #[test]
    fn a_clear_starts_a_retro_the_verbs_file_and_yours_says_so() {
        let (env, store) = crate::testkit::isolated_store("retro-run");
        let mut w = Worklist::new("l", "A list");
        w.body = "## Groups\n\n1. a-1 a-2 a-3\n".into();
        for id in ["a-1", "a-2", "a-3"] {
            let mut t = Task::new(&format!("row {id}"), id);
            t.status_raw = "done".into();
            store.save_task(&t).unwrap();
        }
        store.save_worklist(&w).unwrap();
        // the eligibility figures: 3 rows, 2 hours of wall
        assert!(retro::eligible_with(&store, &w, 3, 7200).is_ok());
        assert!(start(&store, &w, false).is_err(), "no wall recorded, so the automatic path declines");
        let seat = start(&store, &w, true).unwrap();
        assert!(store.task(&seat).is_some());
        assert!(store.worklist("l").unwrap().retro.is_some());
        assert!(dir("l").join("retro.html").is_file());
        let pending = crate::retro_yours::yours_lines(&store);
        assert_eq!(pending, vec![format!("l cleared; its retro {seat} is on retro-1")]);

        let tmp = env.home().join("scratch");
        std::fs::create_dir_all(&tmp).unwrap();
        let args = |rest: &[&str], flags: &[(&str, &str)]| Args::synth("retro", rest, flags);
        let ev = put(&tmp, "ev", "start waited 20m unclaimed");
        let fx = put(&tmp, "fx", "claim sooner");
        let dw = put(&tmp, "dw", "start under 2m");
        let code = file(&store, &args(&["file", "l"], &[("defect", ""), ("title", "Unclaimed start waits twenty minutes"), ("evidence", &ev), ("fix", &fx), ("done-when", &dw)]));
        assert_eq!(code, 0);
        assert!(store.worklist("retro-2").is_some(), "the defects go on a list of their own, not the retros list");
        let dup = file(&store, &args(&["file", "l"], &[("defect", ""), ("title", "Unclaimed start waits twenty minutes"), ("evidence", &ev), ("fix", &fx), ("done-when", &dw)]));
        assert_eq!(dup, 1, "a near title is refused");
        let sum = put(&tmp, "sum", "one defect filed");
        assert_eq!(done(&store, &args(&["done", "l", &sum], &[])), 0);
        let html = std::fs::read_to_string(dir("l").join("retro.html")).unwrap();
        assert!(html.contains("Defects") && html.contains("Unclaimed start"));
        let lines = crate::retro_yours::yours_lines(&store);
        assert_eq!(lines.len(), 1);
        assert!(lines[0].starts_with("l cleared in") && lines[0].contains("1 defects on retro-2") && lines[0].contains("0 questions"), "{}", lines[0]);
    }

    /// cr-events-3 (`wsp-852`): `effort.json` is written at the last barrier,
    /// the pass is recorded after it, and the file the list keeps read 10 min
    /// of check seat where its retro's packet read 18. The clear is launched
    /// before the line telling the pass, so only the event says it here.
    #[test]
    fn the_effort_json_a_cleared_list_keeps_reads_the_pass_as_its_retro_packet_does() {
        let (_env, store) = crate::testkit::isolated_store("retro-one-reading");
        let mut w = Worklist::new("l", "A list");
        w.body = "## Groups\n\n- 1 a-1\n".into();
        w.set_status(crate::model::WorklistStatus::Running);
        store.save_worklist(&w).unwrap();
        let mut t = Task::new("row a-1", "a-1");
        t.status_raw = "done".into();
        store.save_task(&t).unwrap();
        let at = |m: u32| format!("2026-11-23T10:{m:02}:00Z");
        let append = |file: &str, line: String| {
            use std::io::Write;
            std::fs::create_dir_all(&store.state).unwrap();
            let mut f = std::fs::OpenOptions::new().create(true).append(true).open(store.state_file(file)).unwrap();
            writeln!(f, "{line}").unwrap();
        };
        let event = |m: u32, kind: &str, data: Value| append("events.jsonl", json!({ "ts": at(m), "kind": kind, "data": data }).to_string());
        event(0, "task-claimed", json!({ "id": "a-1" }));
        event(5, "task-review", json!({ "id": "a-1" }));
        event(10, "task-verified", json!({ "id": "a-1" }));
        append("cycle.log", format!("{} l group 1: barrier run — 0 step(s), 0 reused, 0 ran, 0 failed, 0s · scope: full", at(10)));
        append("cycle.log", format!("{} spawn l --agent --check 1 --kind claude", at(10)));
        let kept = || -> Value { serde_json::from_str(&std::fs::read_to_string(dir("l").join("effort.json")).unwrap()).unwrap() };
        let of = |v: &Value| (v["totals"]["wall_buckets"]["waiting_seconds"].as_i64(), v["totals"]["wall_buckets"]["check_seat_seconds"].as_i64());

        crate::cmd_report::write_effort(&store, &w, None, "effort report, at the last barrier").unwrap();
        let before = of(&kept());
        event(18, "worklist-go", json!({ "id": "l", "passed": 1 }));
        w.set_status(crate::model::WorklistStatus::Done);
        store.save_worklist(&w).unwrap();
        start(&store, &w, true).unwrap();

        let s = state("l");
        let packet = (s["buckets"]["waiting"].as_i64(), s["buckets"]["check_seat"].as_i64());
        assert_eq!(of(&kept()), packet, "the file and the packet are one reading (written before the pass: {before:?})");
        assert_eq!(packet.1, Some(8 * 60), "the check seat runs to the pass");
    }

    #[test]
    fn a_clear_files_one_retros_list_per_retro_and_spawns_nothing() {
        let (_env, store) = crate::testkit::isolated_store("retro-placed");
        for id in ["p", "q"] {
            let mut w = Worklist::new(id, "A list");
            w.body = "## Groups\n\n1. a-1\n".into();
            store.save_worklist(&w).unwrap();
        }
        let first = start(&store, &store.worklist("p").unwrap(), true).unwrap();
        let r = store.worklist("retro-1").expect("retro-1 is filed");
        assert!(r.is_planned() && r.alone == Some(false));
        let g = &r.groups()[0];
        assert_eq!((g.members.clone(), g.cap, g.agent.as_str()), (vec![first.clone()], Some(2), "claude sonnet high"));
        assert!(g.stop.contains("verifier holding") && g.stop.contains("no fix"), "{}", g.stop);
        assert!(store.worklist("p").unwrap().retro.is_some());
        // the next retro does not join it, though nothing has started it
        let second = start(&store, &store.worklist("q").unwrap(), true).unwrap();
        assert_eq!(store.worklist("retro-1").unwrap().groups()[0].members, vec![first]);
        assert_eq!(store.worklist("retro-2").unwrap().groups()[0].members, vec![second]);
        // and a defect goes on neither of them
        crate::retro_series::file_defect(&store, "d", "e", "f", "d", None, &crate::model::WorkspaceId::Private).unwrap();
        assert_eq!(store.worklist("retro-3").unwrap().title, "Timing retro defects 3");
    }

    fn snapshot(root: &std::path::Path) -> Vec<(String, Vec<u8>)> {
        fn walk(d: &std::path::Path, out: &mut Vec<(String, Vec<u8>)>) {
            let mut es: Vec<_> = std::fs::read_dir(d).into_iter().flatten().flatten().collect();
            es.sort_by_key(|e| e.path());
            for e in es {
                let p = e.path();
                if p.is_dir() {
                    walk(&p, out);
                } else {
                    out.push((p.display().to_string(), std::fs::read(&p).unwrap_or_default()));
                }
            }
        }
        let mut out = Vec::new();
        walk(root, &mut out);
        out
    }

    #[test]
    fn a_bare_retro_prints_the_retro_and_starts_nothing() {
        let (env, store) = crate::testkit::isolated_store("retro-bare");
        let mut w = Worklist::new("c", "A list");
        w.body = "## Groups\n\n1. a-1\n".into();
        store.save_worklist(&w).unwrap();
        let seat = start(&store, &w, true).unwrap();
        let tmp = env.home().join("scratch");
        std::fs::create_dir_all(&tmp).unwrap();
        let ok = put(&tmp, "ok", "nothing to file: the wall was inside the baseline");
        assert_eq!(done(&store, &Args::synth("retro", &["done", "c", &ok], &[])), 0);
        assert_eq!(store.task(&seat).unwrap().status_raw, "review");
        let before = (snapshot(&env.home()), snapshot(&env.state()), snapshot(&crate::artefact::root()));
        let w = store.worklist("c").unwrap();
        let text = show_text(&store, &w);
        assert!(text.contains(&seat) && text.contains("nothing to file: the wall was inside the baseline"), "{text}");
        assert_eq!(crate::retro::retro(&store, &Args::synth("retro", &["c"], &[])), 0);
        assert_eq!(crate::retro::retro(&store, &Args::synth("retro", &["show", "c"], &[])), 0);
        let after = (snapshot(&env.home()), snapshot(&env.state()), snapshot(&crate::artefact::root()));
        assert!(before == after, "the store and the artefacts are byte-identical");
        // starting takes its own verb, and is refused over a retro still at review
        assert_eq!(crate::retro::retro(&store, &Args::synth("retro", &["start", "c"], &[])), 1);
        assert!(snapshot(&env.home()) == before.0);
        let why = start_refusal(&store, &w, None, None).unwrap();
        assert!(why.contains("--replaces"), "{why}");
        assert!(start_refusal(&store, &w, Some(&seat), None).is_none());
    }

    #[test]
    fn the_retro_row_of_record_can_record_done_again_after_it_is_sent_back() {
        let (env, store) = crate::testkit::isolated_store("retro-sent-back");
        let mut w = Worklist::new("d", "A list");
        w.body = "## Groups\n\n1. a-1\n".into();
        store.save_worklist(&w).unwrap();
        let seat = start(&store, &w, true).unwrap();
        let tmp = env.home().join("scratch");
        std::fs::create_dir_all(&tmp).unwrap();
        let one = put(&tmp, "one", "nothing to file: first reading");
        let two = put(&tmp, "two", "nothing to file: corrected reading");
        let a = |f: &str| Args::synth("retro", &["done", "d", f], &[]);
        assert_eq!(done(&store, &a(&one)), 0);
        assert_eq!(done(&store, &a(&two)), 1, "at review, the record stands");
        let mut t = store.task(&seat).unwrap();
        t.status_raw = "doing".into();
        store.save_task(&t).unwrap();
        assert_eq!(done(&store, &a(&two)), 0);
        assert!(show_text(&store, &store.worklist("d").unwrap()).contains("corrected reading"));
        assert_eq!(store.task(&seat).unwrap().status_raw, "review");
    }

    #[test]
    fn a_sent_back_retro_can_file_and_note_and_record_done_again() {
        let (env, store) = crate::testkit::isolated_store("retro-sent-back-file");
        let mut w = Worklist::new("e", "A list");
        w.body = "## Groups\n\n1. a-1\n".into();
        store.save_worklist(&w).unwrap();
        let seat = start(&store, &w, true).unwrap();
        let tmp = env.home().join("scratch");
        std::fs::create_dir_all(&tmp).unwrap();
        let args = |rest: &[&str], flags: &[(&str, &str)]| Args::synth("retro", rest, flags);
        let ok = put(&tmp, "ok", "nothing to file: first reading");
        assert_eq!(done(&store, &args(&["done", "e", &ok], &[])), 0);
        let ev = put(&tmp, "ev", "start waited 20m unclaimed");
        let fx = put(&tmp, "fx", "claim sooner");
        let dw = put(&tmp, "dw", "start under 2m");
        let flags = [("defect", ""), ("title", "Unclaimed start waits twenty minutes"), ("evidence", ev.as_str()), ("fix", fx.as_str()), ("done-when", dw.as_str())];
        assert_eq!(file(&store, &args(&["file", "e"], &flags)), 1, "at review, the record stands");
        let mut t = store.task(&seat).unwrap();
        t.status_raw = "doing".into();
        store.save_task(&t).unwrap();
        assert_eq!(file(&store, &args(&["file", "e"], &flags)), 0);
        let rows = store.worklist("retro-2").unwrap().groups()[0].members.clone();
        let nt = put(&tmp, "nt", "seen again: 18m unclaimed");
        assert_eq!(note(&store, &args(&["note", "e", &rows[0], &nt], &[])), 0);
        assert!(store.task(&rows[0]).unwrap().body.contains("seen again: 18m unclaimed"));
        let two = put(&tmp, "two", "filed one defect and noted it");
        assert_eq!(done(&store, &args(&["done", "e", &two], &[])), 0);
        let s = state("e");
        assert_eq!(s["done"], true);
        assert_eq!(arr(&s, "filed").len(), 1);
        assert_eq!(arr(&s, "notes").len(), 1);
        assert!(show_text(&store, &store.worklist("e").unwrap()).contains("filed one defect"));
        assert_eq!(store.task(&seat).unwrap().status_raw, "review");
    }

    #[test]
    fn recorded_exits_zero_only_once_done_and_again_on_a_second_run() {
        let (env, store) = crate::testkit::isolated_store("retro-recorded");
        let mut w = Worklist::new("g", "A list");
        w.body = "## Groups\n\n1. a-1\n".into();
        store.save_worklist(&w).unwrap();
        assert_eq!(recorded(&store, "g"), 1, "no retro has run");
        assert_eq!(recorded(&store, "nope"), 1, "no such list");
        start(&store, &w, true).unwrap();
        assert_eq!(recorded(&store, "g"), 1, "running, not recorded");
        let tmp = env.home().join("scratch");
        std::fs::create_dir_all(&tmp).unwrap();
        let ok = put(&tmp, "ok", "nothing to file: all clear");
        let args = Args::synth("retro", &["done", "g", &ok], &[]);
        assert_eq!(done(&store, &args), 0);
        assert_eq!(recorded(&store, "g"), 0, "recorded");
        assert_eq!(recorded(&store, "g"), 0, "a barrier's second run, with no FILE in its tree, holds too");
        assert_eq!(done(&store, &args), 1, "whereas `done` refuses once the retro is no longer running");
    }

    #[test]
    fn the_packet_names_recorded_as_the_check() {
        let (_env, store) = crate::testkit::isolated_store("retro-packet-check");
        let mut w = Worklist::new("g", "A list");
        w.body = "## Groups\n\n1. a-1\n".into();
        store.save_worklist(&w).unwrap();
        let p = retro::packet(&store, &w);
        assert!(p.contains("`wsp retro recorded g`, never `wsp retro done`"));
        assert!(p.contains("under `$WSP_SCRATCH`, never in your tree") && p.contains("Commit nothing"), "{p}");
    }

    #[test]
    fn a_wrong_done_is_withdrawn_and_the_row_opens_again() {
        let (env, store) = crate::testkit::isolated_store("retro-withdraw");
        let mut w = Worklist::new("f", "A list");
        w.body = "## Groups\n\n1. a-1\n".into();
        store.save_worklist(&w).unwrap();
        let seat = start(&store, &w, true).unwrap();
        let tmp = env.home().join("scratch");
        std::fs::create_dir_all(&tmp).unwrap();
        let args = |rest: &[&str], flags: &[(&str, &str)]| Args::synth("retro", rest, flags);
        assert_eq!(withdraw(&store, &args(&["withdraw", "f"], &[])), 1, "nothing recorded yet");
        let ok = put(&tmp, "ok", "nothing to file: wrong reading");
        assert_eq!(done(&store, &args(&["done", "f", &ok], &[])), 0);
        assert_eq!(store.task(&seat).unwrap().status_raw, "review");
        // the retro row's own seat may not withdraw what it wrote
        store.set_binding("pane-f", json!({ "task_id": seat }));
        assert!(own_withdraw(&store, &seat, Some("pane-f")).is_some());
        assert!(own_withdraw(&store, &seat, Some("pane-other")).is_none());
        assert!(own_withdraw(&store, &seat, None).is_none());
        assert_eq!(state("f")["done"], true);
        assert_eq!(withdraw(&store, &args(&["withdraw", "f"], &[("notes", "")])), 0);
        let s = state("f");
        assert!(s["done"] != true && s["summary"].is_null() && s["finished"].is_null());
        assert_ne!(store.task(&seat).unwrap().status_raw, "review");
        // the record is open: it can record done again
        let two = put(&tmp, "two", "nothing to file: the right reading");
        assert_eq!(done(&store, &args(&["done", "f", &two], &[])), 0);
        assert_eq!(withdraw(&store, &args(&["withdraw", "f"], &[])), 0);
    }

    #[test]
    fn a_seat_that_files_nothing_says_so() {
        let (env, store) = crate::testkit::isolated_store("retro-nothing");
        let mut w = Worklist::new("m", "A list");
        w.body = "## Groups\n\n1. a-1\n".into();
        store.save_worklist(&w).unwrap();
        start(&store, &w, true).unwrap();
        let tmp = env.home().join("scratch");
        std::fs::create_dir_all(&tmp).unwrap();
        let bad = put(&tmp, "bad", "all fine");
        let ok = put(&tmp, "ok", "nothing to file: the wall was inside the baseline");
        assert_eq!(done(&store, &Args::synth("retro", &["done", "m", &bad], &[])), 1);
        assert_eq!(done(&store, &Args::synth("retro", &["done", "m", &ok], &[])), 0);
    }

    #[test]
    fn a_rerun_notes_the_open_row_and_a_strategic_finding_goes_to_the_ask_list() {
        let (env, store) = crate::testkit::isolated_store("retro-rerun");
        let mut w = Worklist::new("n", "A list");
        w.body = "## Groups\n\n1. a-1\n".into();
        store.save_worklist(&w).unwrap();
        start(&store, &w, true).unwrap();
        let tmp = env.home().join("scratch");
        std::fs::create_dir_all(&tmp).unwrap();
        let ev = put(&tmp, "ev", "start waited 20m unclaimed");
        let fx = put(&tmp, "fx", "claim sooner");
        let dw = put(&tmp, "dw", "start under 2m");
        let args = |rest: &[&str], flags: &[(&str, &str)]| Args::synth("retro", rest, flags);
        let flags = [("defect", ""), ("title", "Unclaimed start waits twenty minutes"), ("evidence", ev.as_str()), ("fix", fx.as_str()), ("done-when", dw.as_str())];
        assert_eq!(file(&store, &args(&["file", "n"], &flags)), 0);
        // the same finding again is refused, and a note goes on the open row instead
        assert_eq!(file(&store, &args(&["file", "n"], &flags)), 1);
        let rows = store.worklist("retro-2").unwrap().groups()[0].members.clone();
        assert_eq!(rows.len(), 1, "no duplicate");
        let nt = put(&tmp, "nt", "seen again: 18m unclaimed");
        assert_eq!(note(&store, &args(&["note", "n", &rows[0], &nt], &[])), 0);
        assert!(store.task(&rows[0]).unwrap().body.contains("seen again: 18m unclaimed"));
        assert_eq!(store.worklist("retro-2").unwrap().groups()[0].members.len(), 1);
        assert!(store.worklist("retro-ask-1").is_none());
    }

    #[test]
    fn a_strategic_finding_given_fix_or_done_when_is_refused_with_nothing_filed() {
        let (env, store) = crate::testkit::isolated_store("retro-strategic-stray");
        let mut w = Worklist::new("n", "A list");
        w.body = "## Groups\n\n1. a-1\n".into();
        store.save_worklist(&w).unwrap();
        start(&store, &w, true).unwrap();
        let tmp = env.home().join("scratch");
        std::fs::create_dir_all(&tmp).unwrap();
        let ev = put(&tmp, "ev", "the cap held three rows idle");
        let fx = put(&tmp, "fx", "raise the cap");
        let ask = put(&tmp, "ask", r#"{"kind":"ask","questions":[{"question":"Raise the cap?","header":"Cap","options":[{"label":"Yes","description":"raise"},{"label":"No","description":"keep"}]}]}"#);
        let flags = [("strategic", ""), ("title", "The cap idles rows"), ("evidence", ev.as_str()), ("ask", ask.as_str()), ("fix", fx.as_str()), ("done-when", fx.as_str())];
        assert_eq!(file(&store, &Args::synth("retro", &["file", "n"], &flags)), 1);
        assert!(store.worklist("retro-ask-1").is_none(), "nothing was filed");
        let ok = [("strategic", ""), ("title", "The cap idles rows"), ("evidence", ev.as_str()), ("ask", ask.as_str())];
        let a = Args::synth("retro", &["file", "n"], &ok);
        assert_eq!(file(&store, &a), 0);
        assert!(a.dropped().is_empty());
    }

    #[test]
    fn retro_html_shows_the_summary_as_prose_and_an_old_baseline_as_no_figure() {
        let w = Worklist::new("h", "A list");
        let (_env, store) = crate::testkit::isolated_store("retro-html");
        let s = json!({
            "buckets": { "working": 600, "waiting": 300 },
            "baseline": [{ "list": "old", "wall": 7200, "buckets": { "working": 0, "waiting": 0 } }, { "list": "older", "wall": 100, "buckets": {} }],
            "summary": "{\"summary\":\"the wall was a wrong-repo stall\"}",
        });
        let h = html(&store, &w, &s);
        assert!(h.contains("no figure"), "{h}");
        assert!(!h.contains("0m</td><td>—"), "{h}");
        assert!(h.contains("the wall was a wrong-repo stall") && !h.contains("{&quot;summary") && !h.contains("{\"summary"), "{h}");
        let plain = html(&store, &w, &json!({ "buckets": {}, "summary": "nothing to file: inside the baseline" }));
        assert!(plain.contains("<pre>nothing to file: inside the baseline</pre>"));
    }

    #[test]
    fn retro_html_shows_the_wall_without_a_park_beside_the_full_one() {
        let w = Worklist::new("h", "A list");
        let (_env, store) = crate::testkit::isolated_store("retro-html-park");
        let h = html(&store, &w, &json!({ "wall": 7200, "parked": 4000, "buckets": { "parked": 4000 }, "baseline": [] }));
        assert!(h.contains("Wall 120m; without the 67m a person parked the list, 53m."), "{h}");
        let none = html(&store, &w, &json!({ "wall": 7200, "parked": 0, "buckets": {}, "baseline": [] }));
        assert!(!none.contains("parked the list"), "{none}");
    }

    #[test]
    fn retro_html_shows_the_wall_without_a_hold_and_names_it() {
        let w = Worklist::new("h", "A list");
        let (_env, store) = crate::testkit::isolated_store("retro-html-held");
        let why = "the list held — since 10:03: the runbook needs <a person>";
        let page = |parked: i64| {
            let e = json!({ "totals": { "wall_buckets": {
                "attributed_seconds": 7200, "parked_seconds": parked,
                "held_seconds": 1700, "held_by": [{ "why": why, "seconds": 1700 }],
            }}});
            let mut s = json!({ "buckets": {}, "baseline": [] });
            set_wall(&mut s, &Figures::of(&e));
            html(&store, &w, &s)
        };
        let named = "Held: the list held — since 10:03: the runbook needs &lt;a person&gt; (28m).</p>";
        let held = page(0);
        assert!(held.contains(&format!("Wall 120m; without the 28m a person held the list, 92m. {named}")), "{held}");
        let both = page(4000);
        assert!(both.contains(&format!("Wall 120m; without the 67m a person parked the list and the 28m a person held it, 25m. {named}")), "{both}");
    }

    #[test]
    fn a_retro_verb_refuses_a_list_its_seat_is_not_the_retro_of() {
        let (env, store) = crate::testkit::isolated_store("retro-wrong-seat");
        let mut rows = Vec::new();
        for id in ["a", "b"] {
            let mut w = Worklist::new(id, "A list");
            w.body = "## Groups\n\n1. x-1\n".into();
            store.save_worklist(&w).unwrap();
            rows.push(start(&store, &w, true).unwrap());
        }
        store.set_binding("pane-a", json!({ "task_id": rows[0] }));
        store.set_binding("pane-b", json!({ "task_id": rows[1] }));
        let tmp = env.home().join("scratch");
        std::fs::create_dir_all(&tmp).unwrap();
        let ok = put(&tmp, "ok", "nothing to file: the wall was inside the baseline");
        let ev = put(&tmp, "ev", "start waited 20m unclaimed");
        let fx = put(&tmp, "fx", "claim sooner");
        let dw = put(&tmp, "dw", "start under 2m");
        let args = |rest: &[&str], flags: &[(&str, &str)]| Args::synth("retro", rest, flags);
        let flags = [("defect", ""), ("title", "Unclaimed start waits twenty minutes"), ("evidence", ev.as_str()), ("fix", fx.as_str()), ("done-when", dw.as_str())];
        let b_before = (snapshot(&dir("b")), store.task(&rows[1]).unwrap().status_raw);

        std::env::set_var(crate::base::seat::SEAT_ENV, "pane-a");
        assert_eq!(done(&store, &args(&["done", "b", &ok], &[])), 1);
        assert_eq!(note(&store, &args(&["note", "b", &rows[1], &ok], &[])), 1);
        assert_eq!(file(&store, &args(&["file", "b"], &flags)), 1);
        let why = wrong_seat(&store, &store.worklist("b").unwrap(), &state("b"), Some("pane-a")).unwrap();
        assert!(why.contains("you are the retro of a") && why.contains("this is b's"), "{why}");
        assert!(b_before == (snapshot(&dir("b")), store.task(&rows[1]).unwrap().status_raw), "b is unchanged");
        assert!(store.worklist("retro-3").is_none(), "nothing was filed: a and b took retro-1 and retro-2");

        // its own list: file, note, done; and a sent-back retro records done again
        assert_eq!(file(&store, &args(&["file", "a"], &flags)), 0);
        assert_eq!(done(&store, &args(&["done", "a", &ok], &[])), 0);
        assert!(show_text(&store, &store.worklist("a").unwrap()).contains("by pane-a on "), "done says who wrote it");
        assert!(std::fs::read_to_string(dir("a").join("retro.html")).unwrap().contains("Written by pane-a"));
        let mut t = store.task(&rows[0]).unwrap();
        t.status_raw = "doing".into();
        store.save_task(&t).unwrap();
        assert_eq!(done(&store, &args(&["done", "a", &ok], &[])), 0);
        // and pane-a's seat is still refused on b once a is sent back
        assert_eq!(done(&store, &args(&["done", "b", &ok], &[])), 1);

        // a hand outside any seat writes either
        std::env::remove_var(crate::base::seat::SEAT_ENV);
        assert_eq!(done(&store, &args(&["done", "b", &ok], &[])), 0);
        assert!(show_text(&store, &store.worklist("b").unwrap()).contains("by a hand outside any seat"));
    }
}

#[cfg(test)]
mod renumbered {
    use super::*;
    use crate::cmd_report::dir;

    /// wsp-1174: a list whose members stand in two unrelated projects has no
    /// home, and its retro went to the inbox where no seat can start; it is
    /// filed under the project most of the members are in.
    #[test]
    fn a_retro_of_a_list_across_two_projects_is_filed_under_the_one_most_members_are_in() {
        let (_env, store) = crate::testkit::isolated_store("retro-two-projects");
        for p in ["wsp", "wsp-hub"] {
            store.save_project(&crate::model::Project::new(p)).unwrap();
        }
        for (id, p) in [("wsp-1", "wsp"), ("wsp-hub-1", "wsp-hub"), ("wsp-2", "wsp")] {
            let mut t = Task::new("a row", id);
            t.project = Some(p.into());
            store.save_task(&t).unwrap();
        }
        let mut w = Worklist::new("mixed", "A list");
        w.body = "## Groups\n\n- 1  wsp-hub-1 wsp-1 wsp-2\n".into();
        store.save_worklist(&w).unwrap();
        assert!(crate::worklist::home(&store, &w).is_none(), "the members share no project");
        let id = start(&store, &w, true).unwrap();
        assert!(id.starts_with("wsp-") && !id.starts_with("wsp-hub-"), "filed under wsp, not the inbox: {id}");
        assert_eq!(store.task(&id).unwrap().project.as_deref(), Some("wsp"));
        assert_eq!(store.worklist(&state("mixed")["retros"].as_str().unwrap().to_string()).unwrap().project.as_deref(), Some("wsp"));

        let mut tie = Worklist::new("tied", "A list");
        tie.body = "## Groups\n\n- 1  wsp-hub-1 wsp-1\n".into();
        store.save_worklist(&tie).unwrap();
        assert_eq!(filing_project(&store, &tie).as_deref(), Some("wsp-hub"), "a tie goes to the first member's");
    }

    /// A list of rows in the given workspaces (`id`, workspace), as a list.
    fn list_in(store: &Store, slug: &str, rows: &[(&str, &str)]) -> Worklist {
        for (id, ws) in rows {
            let mut t = Task::new("a row", id);
            t.status_raw = "done".into();
            t.workspace = ws.parse().unwrap();
            store.save_task(&t).unwrap();
        }
        let mut w = Worklist::new(slug, "A list");
        w.body = format!("## Groups\n\n- 1  {}\n", rows.iter().map(|(i, _)| *i).collect::<Vec<_>>().join(" "));
        store.save_worklist(&w).unwrap();
        w
    }

    fn file_defect_by_hand(env: &crate::util::Isolated, store: &Store, list: &str, title: &str, flags: &[(&str, &str)]) -> i32 {
        let dir = env.home().join("scratch");
        std::fs::create_dir_all(&dir).unwrap();
        let mut f = vec![("defect", ""), ("title", title)];
        let paths: Vec<(String, String)> = ["evidence", "fix", "done-when"]
            .iter()
            .map(|n| {
                let p = dir.join(format!("{title}-{n}")).display().to_string();
                std::fs::write(&p, format!("{n} of {title}")).unwrap();
                (n.to_string(), p)
            })
            .collect();
        for (n, p) in &paths {
            f.push((n.as_str(), p.as_str()));
        }
        f.extend_from_slice(flags);
        file(store, &Args::synth("retro", &["file", list], &f))
    }

    /// wsp-1226: a retro of a list whose members are all in one shared
    /// workspace is filed there, and so is the defect it files; the retro's list
    /// and the defects list follow.
    #[test]
    fn a_retro_of_an_all_shared_list_files_shared_and_so_does_its_defect() {
        let (env, store) = crate::testkit::isolated_store("retro-shared");
        let w = list_in(&store, "l", &[("s-1", "shared:core"), ("s-2", "shared:core")]);
        let seat = start(&store, &w, true).unwrap();
        let row = store.task(&seat).unwrap();
        assert_eq!(row.workspace.to_string(), "shared:core");
        assert!(row.body.contains("filed in shared:core: all 2 members are in shared:core"), "{}", row.body);
        let on = state("l")["retros"].as_str().unwrap().to_string();
        assert_eq!(store.worklist(&on).unwrap().workspace.to_string(), "shared:core");

        assert_eq!(file_defect_by_hand(&env, &store, "l", "a slow wait", &[]), 0);
        let defect = store.tasks().into_iter().find(|t| t.title == "a slow wait").unwrap();
        assert_eq!(defect.workspace.to_string(), "shared:core");
        let list = store.worklists().into_iter().find(|l| l.groups().iter().any(|g| g.members.contains(&defect.id))).unwrap();
        assert_eq!(list.workspace.to_string(), "shared:core", "a shared defect never sits on a private list");
    }

    #[test]
    fn a_retro_of_a_mixed_list_goes_to_the_workspace_most_members_are_in_and_says_why() {
        let (_env, store) = crate::testkit::isolated_store("retro-mixed");
        let w = list_in(&store, "l", &[("a-1", "shared:one"), ("a-2", "shared:two"), ("a-3", "shared:two"), ("a-4", "private")]);
        let seat = start(&store, &w, true).unwrap();
        let row = store.task(&seat).unwrap();
        assert_eq!(row.workspace.to_string(), "shared:two");
        assert!(row.body.contains("2 of 4 members are in shared:two, the workspace most are in"), "{}", row.body);
    }

    #[test]
    fn a_retro_of_a_private_list_stays_private() {
        let (env, store) = crate::testkit::isolated_store("retro-private");
        let w = list_in(&store, "l", &[("p-1", "private"), ("p-2", "private")]);
        let seat = start(&store, &w, true).unwrap();
        assert!(store.task(&seat).unwrap().workspace.is_private());
        assert_eq!(file_defect_by_hand(&env, &store, "l", "a private defect", &[]), 0);
        assert!(store.tasks().into_iter().find(|t| t.title == "a private defect").unwrap().workspace.is_private());
    }

    #[test]
    fn an_explicit_workspace_private_is_honoured_and_logged() {
        let (env, store) = crate::testkit::isolated_store("retro-say-private");
        let w = list_in(&store, "l", &[("s-1", "shared:core")]);
        let seat = start_in(&store, &w, true, Some("private")).unwrap();
        let row = store.task(&seat).unwrap();
        assert!(row.workspace.is_private());
        assert!(row.body.contains("filed in private: --workspace private said so"), "{}", row.body);
        // The defect follows its retro row; and a shared retro's defect can be
        // kept private by the word on the verb.
        assert_eq!(file_defect_by_hand(&env, &store, "l", "follows the row", &[]), 0);
        assert!(store.tasks().into_iter().find(|t| t.title == "follows the row").unwrap().workspace.is_private());
        let w2 = list_in(&store, "m", &[("s-2", "shared:core")]);
        start(&store, &w2, true).unwrap();
        assert_eq!(file_defect_by_hand(&env, &store, "m", "kept back", &[("workspace", "private")]), 0);
        let kept = store.tasks().into_iter().find(|t| t.title == "kept back").unwrap();
        assert!(kept.workspace.is_private());
        assert!(kept.body.contains("--workspace private said so"));
    }

    /// wsp-351: a retro row filed out of the inbox by `wsp mv` is the retro of
    /// record under its new id — the verbs accept its seat, and the list it sits
    /// on, the rows waiting on it and its outputs all follow.
    #[test]
    fn a_retro_row_moved_into_a_project_keeps_its_retro_under_the_new_id() {
        let (env, store) = crate::testkit::isolated_store("retro-mv");
        store.save_project(&crate::model::Project::new("cr")).unwrap();
        let mut w = Worklist::new("l", "A list");
        w.body = "## Groups\n\n1. x-1\n".into();
        store.save_worklist(&w).unwrap();
        let old = start(&store, &w, true).unwrap();
        assert!(old.starts_with(&format!("{}-", crate::store::INBOX_CODE)), "a list with no project seats its retro in the inbox: {old}");
        let on = state("l")["retros"].as_str().unwrap().to_string();
        let mut waiting = Task::new("waits on the retro", "cr-9");
        waiting.project = Some("cr".into());
        waiting.after = vec![old.clone()];
        store.save_task(&waiting).unwrap();
        std::fs::create_dir_all(dir(&old)).unwrap();
        std::fs::write(dir(&old).join("notes.md"), "an output").unwrap();

        assert_eq!(crate::cmd_task::mv(&store, &Args::synth("mv", &[&old], &[("project", "cr")])), 0);
        let new = store.tasks().into_iter().find(|t| t.title == "Timing retro of l").unwrap().id;
        assert!(new.starts_with("cr-"), "{new}");

        let s = state("l");
        assert_eq!(s["row"].as_str(), Some(new.as_str()), "retro.json names the new id");
        assert!(!std::fs::read_to_string(dir("l").join("retro.html")).unwrap().contains(&old), "retro.html names the old id nowhere");
        assert_eq!(store.worklist("l").unwrap().retro.map(|(_, r)| r), Some(new.clone()));
        assert!(store.worklist(&on).unwrap().groups().iter().any(|g| g.members.contains(&new)), "list membership follows");
        assert_eq!(store.task("cr-9").unwrap().after, vec![new.clone()], "after links follow");
        assert!(dir(&new).join("notes.md").is_file() && !dir(&old).exists(), "the row's outputs follow");

        store.set_binding("pane-r", json!({ "task_id": new }));
        assert_eq!(wrong_seat(&store, &store.worklist("l").unwrap(), &s, Some("pane-r")), None);
        let tmp = env.home().join("scratch");
        std::fs::create_dir_all(&tmp).unwrap();
        let ok = tmp.join("ok");
        std::fs::write(&ok, "nothing to file").unwrap();
        let ok = ok.to_string_lossy().into_owned();
        std::env::set_var(crate::base::seat::SEAT_ENV, "pane-r");
        let noted = note(&store, &Args::synth("retro", &["note", "l", &new, &ok], &[]));
        let done_ = done(&store, &Args::synth("retro", &["done", "l", &ok], &[]));
        std::env::remove_var(crate::base::seat::SEAT_ENV);
        assert_eq!((noted, done_), (0, 0), "the retro verbs accept the seat under its new id");
        assert!(show_text(&store, &store.worklist("l").unwrap()).contains(&new));
    }

    /// wsp-897: a renumber outside `wsp mv` — `Store::rename_tasks`, the path
    /// the hub door's `make_way` took for wsp-528 → wsp-558 — leaves
    /// `retro.json` on the old id. The verbs read it through `ids.json`: note
    /// and done accept the seat under the new id, and the rows the run filed
    /// under the old id still count against its cap.
    #[test]
    fn a_retro_row_renumbered_outside_mv_is_read_through_ids_json() {
        let (env, store) = crate::testkit::isolated_store("retro-renumber");
        let mut w = Worklist::new("l", "A list");
        w.body = "## Groups\n\n1. x-1\n".into();
        store.save_worklist(&w).unwrap();
        let old = start(&store, &w, true).unwrap();
        let mut s = state("l");
        s["filed"] = json!((0..MAX_NEW).map(|i| json!({ "kind": "defect", "row": format!("d-{i}"), "list": "defects", "cause": format!("cause {i}"), "run": old })).collect::<Vec<_>>());
        save(&store, &store.worklist("l").unwrap(), &s, "filed under the old id").unwrap();

        let new = "wsp-558".to_string();
        store.rename_tasks(&std::collections::BTreeMap::from([(old.clone(), new.clone())])).unwrap();
        assert_eq!(store.worklist("l").unwrap().retro.map(|(_, r)| r), Some(new.clone()), "the list's retro line follows");
        let s = state("l");
        assert_eq!(s["row"].as_str(), Some(old.as_str()), "the record is left on the old id: this path does not rewrite it");

        store.set_binding("pane-r", json!({ "task_id": new }));
        let w = store.worklist("l").unwrap();
        assert_eq!(wrong_seat(&store, &w, &s, Some("pane-r")), None, "the seat under the new id is the retro of record");
        assert_eq!(row_of_record(&store, &w, &s), Some(new.clone()));
        assert_eq!(filed_by(&store, &s, &new), MAX_NEW, "rows filed under the old id count against the cap");

        let tmp = env.home().join("scratch");
        std::fs::create_dir_all(&tmp).unwrap();
        let ok = tmp.join("ok");
        std::fs::write(&ok, "nothing more to file").unwrap();
        let ok = ok.to_string_lossy().into_owned();
        std::env::set_var(crate::base::seat::SEAT_ENV, "pane-r");
        let filed = file(&store, &Args::synth("retro", &["file", "l"], &[("defect", ""), ("title", "a sixth cause")]));
        let noted = note(&store, &Args::synth("retro", &["note", "l", &new, &ok], &[]));
        let done_ = done(&store, &Args::synth("retro", &["done", "l", &ok], &[]));
        std::env::remove_var(crate::base::seat::SEAT_ENV);
        assert_eq!(filed, 1, "the cap still holds across the renumber");
        assert_eq!((noted, done_), (0, 0), "note and done accept the seat under its new id");
        let s = state("l");
        assert_eq!(s["row"].as_str(), Some(new.as_str()), "the record heals at its next write");
        assert_eq!(arr(&s, "filed").len(), MAX_NEW, "nothing past the cap was filed");
        assert_eq!(store.task(&new).unwrap().status_raw, "review", "done moves the row under its new id");
    }
}
