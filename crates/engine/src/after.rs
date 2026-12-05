//! Member dependencies: `after:`, the edge that says **this task rests on
//! that one** (`wsp-256`; compound `docs/ux-design.md` §19.8, Ed's answers in
//! compound-425 d6).
//!
//! # A wait, never provenance
//!
//! Group order already says that every member of group N waits on barrier
//! N-1. `after:` says *which* earlier member, and inside one group it adds a
//! wait the group cannot express. What made a task is `parent`; an edge here
//! that only means "this came out of that" would hold a member for nothing,
//! so the verb's help says so too.
//!
//! # On the task, read by every list
//!
//! The field is the task's ([`crate::model::Task::after`]), and every list
//! that holds both ends reads the one edge. That is why two of the five
//! refusals are checked against lists: an edge has to make sense in each list
//! it lands in, and a list edit has to keep making sense of the edges its
//! members already carry. **An edge to a task that is not on the list is not
//! an error** — the list carries it, the graph draws it as `not on this list`,
//! and the run ignores it.
//!
//! # A list, and a wait on another list (`wsp-870`)
//!
//! `<on>` may be a list: a done-when item only that list's run can show is a
//! wait on it, and it is finished when the list is done or cancelled. A
//! member at `doing` that names a list, or a row another list holds, is
//! written a [`crate::cycle::PREREQUISITE`] line: it releases its seat, and
//! its run seats it again once that has [`landed`] ([`wait_elsewhere`]). So
//! nobody has to remember a watch.
//!
//! # What the run does with it
//!
//! **A row run as legs is held by every edge** (`wsp-835`): while anything it
//! names is open ([`open_on`]) the run starts no leg of it. A leg already
//! running runs on, and `wsp spawn --leg` by hand is not held. **So is a row
//! run as pieces** (`wsp-1127`): the run opens no piece of it, and a piece
//! already running runs on.
//!
//! For a whole member a **same-group** edge holds it, and so does an edge to a row
//! another unfinished list holds, planned or held (`wsp-885`): the run starts it once
//! each member of its own group it rests on has **landed** ([`landed`]). Not
//! once it *holds* — that adds a verifier's whole turn to every wait — and
//! not once it is `done`, which is the person's. A cross-group edge is
//! already held by the barrier between, and an edge to a row no list holds by
//! nothing the list can see. A held member is at `todo` and unclaimed, so it is never
//! counted against the group's `parallel`; and cycles are refused when the
//! edge is set, so a hold always ends.
//!
//! **A collecting measure holds its reader the same way** (`wsp-778`,
//! [`crate::measuring`]): no edge is written, [`open_on`] and [`waiting`] name
//! `measure <name>`, and the hold ends when the ledger covers the span.
//!
//! Sent back after it landed, the member waited on changes nothing further
//! here: whatever started on it has started, and the barrier reads both.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::json;

use crate::model::{Group, Status, Task, Worklist, WorklistStatus};
use crate::store::Store;
use crate::util::Paint;
use crate::worklist::{self, Reading, Repos, Settlement};
use crate::base::args::Args;

/// `wsp after <task> <on>…` replaces the task's list, `wsp after <task>
/// --clear` empties it, and `wsp after <task>` reads it.
///
/// Replaces rather than adds, so the line typed is the whole of the answer and
/// a reader of the shell history never has to reconstruct a list from a
/// sequence of edits.
pub fn run(store: &Store, args: &Args) -> i32 {
    const USAGE: &str = "usage: wsp after <task> <on>…   |   wsp after <task> --clear";
    let Some(needle) = args.rest.first().cloned() else {
        eprintln!("{USAGE}");
        return 2;
    };
    let t = match store.task_or_why(&needle) {
        Ok(t) => t,
        Err(why) => {
            eprintln!("{why}");
            return 1;
        }
    };
    let typed: Vec<String> = args.rest.iter().skip(1).flat_map(|s| split(s)).collect();
    let clear = args.has("clear");
    if clear && !typed.is_empty() {
        eprintln!("wsp: --clear empties the list, and `wsp after {} <on>…` replaces it — not both", t.id);
        return 2;
    }
    if !clear && typed.is_empty() {
        return print(store, args, &t);
    }

    let on = match resolve(store, &t.id, &typed) {
        Ok(on) => on,
        Err(why) => {
            eprintln!("wsp: {why}");
            return 1;
        }
    };
    let saved = store.locked(|| -> Result<Task, String> {
        let mut t = store.find_task(&t.id).ok_or_else(|| format!("{} went away", t.id))?;
        refuse(store, &t, &on)?;
        t.after = on.clone();
        t.touch();
        store.save_task(&t).map_err(|e| format!("write failed: {e}"))?;
        Ok(t)
    });
    let t = match saved {
        Ok(t) => t,
        Err(why) => {
            eprintln!("wsp: {why}");
            return 1;
        }
    };
    store.log_event("task-after", json!({ "id": t.id, "after": t.after }));
    store.git_commit(&match t.after.is_empty() {
        true => format!("wsp: {} rests on nothing", t.id),
        false => format!("wsp: {} after {}", t.id, t.after.join(" ")),
    });
    // A same-group edge cannot change under a started group (refusal 5), and a
    // leg this holds or frees is read by the run's next step. No poke.
    let waits = wait_elsewhere(store, &t.id, &on);
    if !args.json() {
        for (o, list) in &waits {
            eprintln!(
                "note: {} waits on {o}: commit, `wsp release {}`, and the `{list}` run seats it again once {o} has {}",
                t.id,
                t.id,
                if store.task(o).is_some() { "landed" } else { "finished" }
            );
        }
        for line in legs_said(store, &t).into_iter().chain(pieces_said(store, &t)) {
            eprintln!("note: {line}");
        }
        for w in store.worklists().iter().filter(|w| w.status() != WorklistStatus::Done) {
            for line in chains(store, w, Some(&t.id)) {
                eprintln!("note: on `{}`, {line}", w.id);
            }
        }
    }
    print(store, args, &t)
}

/// What `t` rests on that has not landed or finished. While there is any, the
/// run starts no leg of `t` (`wsp-835`) and opens no piece (`wsp-1127`).
pub fn open_on(store: &Store, t: &Task) -> Vec<String> {
    let mut repos = None;
    let mut open: Vec<String> = t.after.iter().filter(|o| !landed(store, &mut repos, o)).cloned().collect();
    open.extend(crate::measuring::collecting_for(store, &t.id).into_iter().map(|m| format!("measure {m}")));
    open
}

/// What the edges just written do to a row run as legs: to each leg running,
/// which they do not stop, and to the ones still to start.
fn legs_said(store: &Store, t: &Task) -> Vec<String> {
    use crate::legs::State;
    let all = crate::legs::legs(t);
    let open = open_on(store, t).join(" ");
    let until = format!("until each of {open} has landed or finished");
    let mut out: Vec<String> = all
        .iter()
        .filter(|l| l.state == State::Running)
        .map(|l| {
            let seat = l.held_seat().map(|p| format!(" in {p}")).unwrap_or_default();
            let then = match open.is_empty() {
                true => "nothing the row rests on is open, so no leg is held".to_string(),
                false => format!("the run starts no other leg of {}, nor this one again if it is reset or lost, {until}", t.id),
            };
            format!("leg {} of {} is running{seat} and runs on, this does not stop it: {then}", l.name, t.id)
        })
        .collect();
    if out.is_empty() && !open.is_empty() && all.iter().any(|l| l.state == State::Pending) {
        out.push(format!("the run starts no leg of {} {until}", t.id));
    }
    out
}

/// What the edges just written do to a row run as pieces: to each piece
/// running, which they do not stop, and to the ones still to open (`wsp-1127`).
fn pieces_said(store: &Store, t: &Task) -> Vec<String> {
    use crate::pieces::State;
    if !crate::pieces::staged(t) {
        return Vec::new();
    }
    let rec = crate::pieces::record(t);
    let open = open_on(store, t).join(" ");
    let until = format!("until each of {open} has landed or finished");
    let mut out: Vec<String> = rec
        .pieces
        .iter()
        .filter(|p| p.state == State::Running)
        .map(|p| {
            let seat = p.held_seat().map(|s| format!(" in {s}")).unwrap_or_default();
            let then = match open.is_empty() {
                true => "nothing the row rests on is open, so no piece is held".to_string(),
                false => format!("the run opens no other piece of {}, nor this one again if it is reset or lost, {until}", t.id),
            };
            format!("piece {} of {} is running{seat} and runs on, this does not stop it: {then}", p.n, t.id)
        })
        .collect();
    if out.is_empty() && !open.is_empty() && rec.pieces.iter().any(|p| p.state == State::Pending) {
        out.push(format!("the run opens no piece of {} {until}", t.id));
    }
    out
}

/// The receipt, which is also the reading: what it rests on now.
fn print(store: &Store, args: &Args, t: &Task) -> i32 {
    if args.json() {
        println!("{}", json!({ "id": t.id, "after": t.after }));
        return 0;
    }
    let p = Paint::new();
    if t.after.is_empty() {
        println!("{}  {}", p.bold(&t.id), p.dim("rests on nothing"));
        return 0;
    }
    println!("{}  {}", p.bold(&t.id), p.dim("after"));
    for on in &t.after {
        if let Some(l) = list_named(store, on) {
            println!("  {}  {}  {}", p.dim(&l.id), p.dim(&crate::util::pad(l.status().as_str(), 8)), crate::util::truncate(&l.title, 56));
            continue;
        }
        match store.find_task(on) {
            Some(o) => println!("  {}  {}  {}", p.dim(&o.id), p.dim(&crate::util::pad(o.status().as_str(), 8)), crate::util::truncate(&o.title, 56)),
            None => println!("  {}  {}", p.dim(on), p.dim("no task answers to it")),
        }
    }
    0
}

/// Ids as typed, one per word or comma: `--after 351,352` and
/// `--after 351 --after 352` say the same thing.
pub fn split(s: &str) -> Vec<String> {
    s.split([',', ' ']).map(str::trim).filter(|x| !x.is_empty()).map(str::to_string).collect()
}

/// The list `needle` names, when no task has that id. Asked before a task is
/// searched for by title, so a list's slug is never read as the row whose
/// title mentions it.
pub fn list_named(store: &Store, needle: &str) -> Option<Worklist> {
    match store.task(needle) {
        Some(_) => None,
        None => store.worklist(needle),
    }
}

/// Write the wait on each of `on` that `task`'s own run cannot see end: a
/// list, or a row another list holds. Only for a member at `doing` of a
/// running list, and not for a row run as legs or pieces, whose seats this
/// does not hold. Returns each wait with the list that will seat it again.
fn wait_elsewhere(store: &Store, task: &str, on: &[String]) -> Vec<(String, String)> {
    let waits = store.locked(|| {
        let mut out: Vec<(String, String)> = Vec::new();
        let Some(mut t) = store.find_task(task) else { return out };
        if t.status() != Status::Doing {
            return out;
        }
        let lists = store.worklists();
        let holds = |w: &Worklist, id: &str| ordinal_of(&w.groups(), id).is_some();
        let mine = lists.iter().find(|w| w.status() == WorklistStatus::Running && holds(w, &t.id));
        let mut repos = None;
        for o in on {
            let elsewhere = list_named(store, o).is_some()
                || (!mine.is_some_and(|m| holds(m, o))
                    && lists.iter().any(|w| w.status() != WorklistStatus::Done && !holds(w, &t.id) && holds(w, o)));
            if !elsewhere {
                continue;
            }
            // A row run as legs or pieces releases nothing: `after` holds its
            // next leg or piece, which [`legs_said`] and [`pieces_said`] say.
            if crate::legs::staged(&t) || crate::pieces::staged(&t) {
                continue;
            }
            // A member is told when it is not to release: nothing would seat it.
            let Some(mine) = mine.filter(|_| !crate::inner::run_inside(&t)) else {
                eprintln!(
                    "note: no wait on {o} is written, so do not release for it: {} is run as legs or pieces, or no running list holds it",
                    t.id
                );
                continue;
            };
            // An edge set before the lists stood as they do now.
            if let Some(at) = needs(store, &open_lists(store, &[]), o, &t.id) {
                eprintln!("note: no wait on {o} is written, so do not release for it: `{at}` holds {}, so {o} would never finish first", t.id);
                continue;
            }
            if landed(store, &mut repos, o) {
                eprintln!("note: {o} has already landed or finished, so nothing waits on it: name the list whose run is still to show it");
                continue;
            }
            t.log(&format!(
                "{} {o} waited on from {}: release the seat; the run seats this row again once it has landed or finished, \
                 to read there what it waited for and close",
                crate::cycle::PREREQUISITE,
                mine.id
            ));
            out.push((o.clone(), mine.id.clone()));
        }
        if !out.is_empty() {
            t.touch();
            if store.save_task(&t).is_err() {
                out.clear();
            }
        }
        out
    });
    if !waits.is_empty() {
        store.git_commit(&format!("wsp: {task} waits on {}", waits.iter().map(|(o, _)| o.as_str()).collect::<Vec<_>>().join(" ")));
    }
    waits
}

/// The ids typed, as the tasks' own ids or the lists' slugs, in order and
/// once each — and refusals 1 and 2, which need nothing but the typing.
///
/// `task` is the id of the task the edges are for, or `None` for one that does
/// not exist yet (`wsp add --after`), which cannot be named and so cannot be
/// named twice.
pub fn resolve(store: &Store, task: &str, typed: &[String]) -> Result<Vec<String>, String> {
    let mut out: Vec<String> = Vec::new();
    for needle in typed {
        let on = match list_named(store, needle) {
            Some(l) => l.id,
            None => {
                store
                    .task_or_why(needle)
                    .map_err(|why| format!("{task} cannot rest on `{needle}`: {}", why.trim_start_matches("wsp: ")))?
                    .id
            }
        };
        // 1. On itself. Not a wait on anything, and the cycle of length one.
        if on == task {
            return Err(format!("{task} cannot rest on itself"));
        }
        if !out.contains(&on) {
            out.push(on);
        }
    }
    Ok(out)
}

/// Refusals 3 to 5 for setting `t`'s edges to `on`: a cycle among tasks, and
/// against every list holding both ends, an end in the wrong order or a
/// same-group edge changed under a started group.
///
/// Only the edges being added are checked for order, and only the edges
/// changing for a started group, so an edge a list already carries is never
/// the reason a different edit is refused.
pub fn refuse(store: &Store, t: &Task, on: &[String]) -> Result<(), String> {
    let tasks = store.tasks();
    // 3. A cycle: something `t` would rest on rests, by some path, on `t`.
    let edges: BTreeMap<&str, &[String]> = tasks.iter().map(|x| (x.id.as_str(), x.after.as_slice())).collect();
    for first in on {
        if let Some(path) = path_to(&edges, first, &t.id) {
            return Err(format!(
                "{} cannot rest on {first}: it would make a cycle — {} → {}",
                t.id,
                t.id,
                path.join(" → ")
            ));
        }
    }

    let added: Vec<&String> = on.iter().filter(|o| !t.after.contains(o)).collect();
    let changed: Vec<&String> =
        added.iter().copied().chain(t.after.iter().filter(|o| !on.contains(o))).collect();
    for w in store.worklists().iter().filter(|w| w.status() != WorklistStatus::Done) {
        let groups = w.groups();
        let Some(mine) = ordinal_of(&groups, &t.id) else { continue };
        let started = crate::cmd_worklist::started_groups(store, w);
        for o in &changed {
            let Some(theirs) = ordinal_of(&groups, o) else { continue };
            // 4. The task it rests on would run after it.
            if theirs > mine && added.contains(o) {
                return Err(format!(
                    "{} cannot rest on {o}: on `{}`, {o} is in group {theirs}, after {}'s group {mine} — \
                     `wsp worklist mv {} {o} --group {mine}` or earlier puts them in order",
                    t.id, w.id, t.id, w.id
                ));
            }
            // 5. A same-group edge is a hold the run reads, and a group the
            // run has started has already been read.
            if theirs == mine && mine <= started {
                let verb = if added.contains(o) { "cannot rest on" } else { "cannot stop resting on" };
                return Err(format!(
                    "{} {verb} {o} now: both are in group {mine} of `{}`, which its run has started, \
                     and the run read that group's holds when it did",
                    t.id, w.id
                ));
            }
        }
    }
    // What cannot finish until `t` does is never waited out. Asked last, so
    // an edge out of order on one list is told how to be put right.
    for o in &added {
        if let Some(at) = needs(store, &open_lists(store, &[]), o, &t.id) {
            let what = if list_named(store, o).is_some() { "the list " } else { "" };
            return Err(format!("{} cannot rest on {what}{o}: `{at}` holds {}, so {o} would never finish first", t.id, t.id));
        }
    }
    Ok(())
}

/// The lists not done, as they stand or, for each one in `next`, as an edit is
/// about to write it.
fn open_lists(store: &Store, next: &[Worklist]) -> Vec<Worklist> {
    store
        .worklists()
        .into_iter()
        .map(|w| next.iter().find(|n| n.id == w.id).cloned().unwrap_or(w))
        .filter(|w| w.status() != WorklistStatus::Done)
        .collect()
}

/// A list edit, `next` being each list it writes as it would be written: it is
/// refused where a member's `after` wait that could finish no longer would.
/// What [`refuse`] asks as a wait is written, asked again of the waits already
/// there (`wsp-1009`). One that could not finish before the edit is no reason
/// to refuse it.
pub fn refuse_stuck(store: &Store, next: &[Worklist]) -> Result<(), String> {
    let (was, now) = (open_lists(store, &[]), open_lists(store, next));
    let mut repos = None;
    for t in store.tasks() {
        if t.after.is_empty() || !now.iter().any(|w| ordinal_of(&w.groups(), &t.id).is_some()) || landed(store, &mut repos, &t.id) {
            continue;
        }
        for o in &t.after {
            if landed(store, &mut repos, o) {
                continue;
            }
            let Some(at) = needs(store, &now, o, &t.id) else { continue };
            if needs(store, &was, o, &t.id).is_none() {
                return Err(format!(
                    "{id} rests on {o} (after:), and after this edit {o} would never finish first: `{at}` holds {id} — \
                     `wsp after {id}` says what it rests on",
                    id = t.id
                ));
            }
        }
    }
    Ok(())
}

/// The open list holding `task` that stands between `on`, a list or a row, and
/// its finish: `on` cannot finish until `task` has. `None` where it can.
///
/// A list finishes after the lists it waits on (`worklist after`) and each of
/// its members. A row lands after the lists its own list waits on, the earlier
/// groups there, and what it is waiting on itself: every edge for a member at
/// `doing`, which may have released for it, or run as legs or pieces, and otherwise only
/// the same-group ones the run holds.
fn needs(store: &Store, lists: &[Worklist], on: &str, task: &str) -> Option<String> {
    let holder = |id: &str| lists.iter().find(|w| ordinal_of(&w.groups(), id).is_some()).map(|w| w.id.clone());
    let mut repos = None;
    let (mut next, mut seen) = (vec![on.to_string()], BTreeSet::new());
    while let Some(at) = next.pop() {
        if !seen.insert(at.clone()) {
            continue;
        }
        if let Some(named) = list_named(store, &at) {
            // A done list is not among them: nothing is waited for there.
            let Some(l) = lists.iter().find(|l| l.id == named.id) else { continue };
            let groups = l.groups();
            if ordinal_of(&groups, task).is_some() {
                return Some(l.id.clone());
            }
            next.extend(l.after.iter().cloned());
            next.extend(groups.into_iter().flat_map(|g| g.members));
            continue;
        }
        if at == task {
            return holder(task);
        }
        if landed(store, &mut repos, &at) {
            continue;
        }
        let Some(row) = store.find_task(&at) else { continue };
        // A row run as legs or pieces is held by every edge too, whatever its
        // status (`wsp-835`, `wsp-1127`).
        let doing = row.status() == Status::Doing || crate::legs::staged(&row) || crate::pieces::staged(&row);
        if doing {
            next.extend(row.after.iter().cloned());
        }
        for w in lists {
            let groups = w.groups();
            let Some(n) = ordinal_of(&groups, &row.id) else { continue };
            next.extend(w.after.iter().cloned());
            let earlier = groups[..n - 1].iter().flat_map(|g| &g.members);
            for m in earlier {
                if m == task {
                    return Some(w.id.clone());
                }
                next.push(m.clone());
            }
            if !doing {
                next.extend(row.after.iter().filter(|o| groups[n - 1].members.contains(o)).cloned());
            }
        }
    }
    None
}

/// Refusals 4 and 5 for a list edit: `before` is the list as it stands, and
/// `groups` the membership it is about to be written with.
///
/// Only what the edit **changes** is refused — an edge out of order that the
/// edit made, or a same-group edge in a started group that it added or took
/// away. A list already carrying an out-of-order edge, from a hand edit or
/// from before this, is not made uneditable by it.
pub fn refuse_membership(store: &Store, before: &Worklist, groups: &[Group]) -> Result<(), String> {
    let tasks = store.tasks();
    let after_of: BTreeMap<&str, &[String]> = tasks.iter().map(|x| (x.id.as_str(), x.after.as_slice())).collect();
    let old = before.groups();
    // A member joining the list it rests on would wait for its own end.
    let joins = |m: &&String| {
        ordinal_of(&old, m).is_none() && after_of.get(m.as_str()).is_some_and(|on| on.contains(&before.id))
    };
    if let Some(m) = groups.iter().flat_map(|g| &g.members).find(joins) {
        return Err(format!(
            "{m} rests on the list `{id}` (after:), so it cannot be a member of it — `wsp after {m}` says what it rests on",
            id = before.id
        ));
    }
    let late = |gs: &[Group]| -> BTreeSet<(String, String, usize, usize)> {
        edges_on(gs, &after_of)
            .into_iter()
            .filter(|(_, _, mine, theirs)| theirs > mine)
            .collect()
    };
    let was: BTreeSet<(String, String)> = late(&old).into_iter().map(|(m, o, _, _)| (m, o)).collect();
    if let Some((m, o, mine, theirs)) = late(groups).into_iter().find(|(m, o, _, _)| !was.contains(&(m.clone(), o.clone()))) {
        return Err(format!(
            "{m} rests on {o} (after:), and this would put {o} in group {theirs} of `{}`, after {m}'s group {mine} — \
             `wsp after {m}` says what it rests on",
            before.id
        ));
    }

    let started = crate::cmd_worklist::started_groups(store, before);
    let same = |gs: &[Group], n: usize| -> BTreeSet<(String, String)> {
        edges_on(gs, &after_of)
            .into_iter()
            .filter(|(_, _, mine, theirs)| *mine == n && *theirs == n)
            .map(|(m, o, _, _)| (m, o))
            .collect()
    };
    for n in 1..=started.min(old.len()) {
        let (then, now) = (same(&old, n), same(groups, n));
        if let Some((m, o)) = now.symmetric_difference(&then).next() {
            let verb = if now.contains(&(m.clone(), o.clone())) { "add" } else { "take away" };
            return Err(format!(
                "this would {verb} a hold in group {n} of `{}` — {m} rests on {o} (after:), and the run \
                 has started that group and already read its holds",
                before.id
            ));
        }
    }
    Ok(())
}

/// Every edge whose two ends are both on these groups: `(member, on, member's
/// group, on's group)`, ordinals 1-based.
fn edges_on(groups: &[Group], after_of: &BTreeMap<&str, &[String]>) -> Vec<(String, String, usize, usize)> {
    let mut out = Vec::new();
    for (i, g) in groups.iter().enumerate() {
        for m in &g.members {
            for o in after_of.get(m.as_str()).copied().unwrap_or_default() {
                if let Some(theirs) = ordinal_of(groups, o) {
                    out.push((m.clone(), o.clone(), i + 1, theirs));
                }
            }
        }
    }
    out
}

/// The group a task is in on this list, 1-based.
fn ordinal_of(groups: &[Group], id: &str) -> Option<usize> {
    groups.iter().position(|g| g.members.iter().any(|m| m == id)).map(|i| i + 1)
}

/// The path from `from` to `to` along `after:` edges, `from` first and `to`
/// last, if there is one. Depth-first, each task once.
fn path_to(edges: &BTreeMap<&str, &[String]>, from: &str, to: &str) -> Option<Vec<String>> {
    fn walk(edges: &BTreeMap<&str, &[String]>, at: &str, to: &str, seen: &mut BTreeSet<String>, path: &mut Vec<String>) -> bool {
        path.push(at.to_string());
        if at == to {
            return true;
        }
        if seen.insert(at.to_string()) {
            for next in edges.get(at).copied().unwrap_or_default() {
                if walk(edges, next, to, seen, path) {
                    return true;
                }
            }
        }
        path.pop();
        false
    }
    let mut path = Vec::new();
    walk(edges, from, to, &mut BTreeSet::new(), &mut path).then_some(path)
}

/// Each member of `g` with edges, and every edge it has — on the list or off
/// it. What `worklist show --json` carries as a group's `after`.
pub fn of_group(tasks: &[Task], g: &Group) -> BTreeMap<String, Vec<String>> {
    g.members
        .iter()
        .filter_map(|m| tasks.iter().find(|t| &t.id == m))
        .filter(|t| !t.after.is_empty())
        .map(|t| (t.id.clone(), t.after.clone()))
        .collect()
}

/// The run's holds on group `g`: each member it has not started, and the
/// members **of its own group** it rests on that have not landed.
///
/// Not started is `todo` and unclaimed, which is [`crate::cycle`]'s own test
/// for a member it may start; a member already going is waiting on nothing.
pub fn waiting(store: &Store, g: &Group) -> BTreeMap<String, Vec<String>> {
    let claims = store.claims();
    let mut repos: Option<Repos> = None;
    let mut out = BTreeMap::new();
    let lists = store.worklists();
    for m in &g.members {
        let Some(t) = store.find_task(m) else { continue };
        if t.status() != Status::Todo || claims.contains_key(&t.id) {
            continue;
        }
        // A row another, unfinished list holds — planned or held as it may be —
        // is waited on too: the member is not seated while it sits unlanded.
        let elsewhere = |o: &String| {
            lists.iter().any(|w| w.status() != WorklistStatus::Done && ordinal_of(&w.groups(), o).is_some() && ordinal_of(&w.groups(), m).is_none())
        };
        let on: Vec<String> = t
            .after
            .iter()
            .filter(|o| g.members.contains(o) || elsewhere(o))
            .filter(|o| !landed(store, &mut repos, o))
            .cloned()
            .chain(crate::measuring::collecting_for(store, &t.id).into_iter().map(|m| format!("measure {m}")))
            .collect();
        if !on.is_empty() {
            out.insert(t.id.clone(), on);
        }
    }
    out
}

/// The `after:` chains inside one group of `w`, reported at planning
/// (`wsp-471`): a member that rests on another of its own group is not started
/// until that one has landed, so a chain of `n` members costs `n` turns of the
/// group's wall whatever `parallel` allows (react-pass-2's compounding-133 sat
/// an hour on compounding-132). Each line names the chain and the two ways out
/// — a later group, or acceptance. `only` limits it to the groups holding that
/// task.
pub fn chains(store: &Store, w: &Worklist, only: Option<&str>) -> Vec<String> {
    let mut out = Vec::new();
    for (i, g) in w.groups().iter().enumerate() {
        if only.is_some_and(|t| !g.members.iter().any(|m| m == t)) {
            continue;
        }
        let edges: BTreeMap<&str, Vec<&str>> = g
            .members
            .iter()
            .filter_map(|m| store.find_task(m).map(|t| (m.as_str(), t)))
            .map(|(m, t)| (m, g.members.iter().map(String::as_str).filter(|o| t.after.iter().any(|a| a == o)).collect()))
            .collect();
        // Longest chain ending at each member, by depth; chains are short.
        fn depth<'a>(m: &'a str, edges: &BTreeMap<&'a str, Vec<&'a str>>, seen: &mut Vec<&'a str>) -> Vec<&'a str> {
            if seen.contains(&m) {
                return vec![m];
            }
            seen.push(m);
            let best = edges.get(m).into_iter().flatten().map(|o| depth(o, edges, seen)).max_by_key(Vec::len).unwrap_or_default();
            seen.pop();
            let mut c = best;
            c.push(m);
            c
        }
        let mut longest: Vec<&str> = Vec::new();
        for m in edges.keys() {
            let c = depth(m, &edges, &mut Vec::new());
            if c.len() > longest.len() {
                longest = c;
            }
        }
        if longest.len() >= 2 {
            out.push(format!(
                "group {}: {} run one after another, since each waits for the one before to land — the group's wall is \
                 {} turns whatever its parallel allows. Split them into groups (`wsp worklist mv {} {} --group {}`) or accept it.",
                i + 1,
                longest.join(" → "),
                longest.len(),
                w.id,
                longest.last().copied().unwrap_or_default(),
                i + 2
            ));
        }
    }
    out
}

/// Whether a member's work is on the trunk — the event a hold waits for. For
/// a list, whether it is done or cancelled.
///
/// **The member's own record first**: `wsp land` writes [`crate::repair::LANDED`]
/// on it, and so does the repair that finds a landing nobody recorded. It is
/// read rather than git because the run asks on every tick, and because it
/// stays true when the member is sent back afterwards — which is the rule
/// (§19.8): what started on it has started, and the barrier reads both.
///
/// Then, for a member that is settled with nothing recorded, git: a member
/// with no repository at all (design-only work) or whose branch holds nothing
/// the trunk has not got is as landed as it will ever be. One git reading per
/// such member, and only for one at `review` or `done` without the line.
pub fn landed(store: &Store, repos: &mut Option<Repos>, id: &str) -> bool {
    if let Some(l) = list_named(store, id) {
        return l.status() == WorklistStatus::Done;
    }
    let Some(t) = store.find_task(id) else { return true };
    if crate::repair::landed(&t).is_some() {
        return true;
    }
    if !Settlement::of(&t).settled() {
        return false;
    }
    let repos = repos.get_or_insert_with(|| Repos::new(store));
    worklist::member(store, repos, id, Reading::Landed).finished()
}

/// The verbs this module answers to, each with the help it carries. `main` and
/// the help text are assembled from these; nothing in `main.rs` names them.
pub const VERBS: &[crate::verbs::Verb] = &[
    crate::verbs::Verb {
        names: &["after"],
        run: run,
        help: &[
            crate::verbs::Help {
                section: crate::verbs::Section::Tasks,
                order: 330,
                text: r##"  wsp after <id> <on>…              it rests on those rows or lists: a wait,
                                    never where it came from (that is --parent).
                                    A run starts it once each one in its own
                                    group has landed. A running member that
                                    names a list, or a row another list holds,
                                    releases and is seated again once that has
                                    finished. A row run as legs starts none while
                                    any is open; a running leg runs on.
                                    --clear empties it, bare reads it.
                                    Refused on itself, a cycle, or a list with
                                    <on> in a later group or this group started"##,
            },
        ],
    },
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Group;
    use crate::store::Store;

    /// A store of its own and nothing ambient, as `cmd_worklist`'s tests
    /// have it: nothing here reads the environment, so these run side by side.
    fn store_named(tag: &str) -> Store {
        let root = std::env::temp_dir().join(format!("wsp-after-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let store = Store::at(root.clone(), root.join("state"));
        store.ensure_dirs().unwrap();
        store
    }

    fn task(store: &Store, id: &str, after: &[&str]) {
        let mut t = Task::new(id, id);
        t.project = Some("p".into());
        t.after = after.iter().map(|s| s.to_string()).collect();
        store.save_task(&t).unwrap();
    }

    fn list(store: &Store, id: &str, groups: &[&[&str]], status: WorklistStatus) {
        let mut w = Worklist::new(id, id);
        w.set_status(status);
        let gs: Vec<Group> = groups
            .iter()
            .map(|g| Group { members: g.iter().map(|s| s.to_string()).collect(), agent: "claude".into(), ..Group::default() })
            .collect();
        w.set_groups(&gs);
        store.save_worklist(&w).unwrap();
    }

    /// `wsp-471`: a chain inside one group is reported at planning; independent
    /// members and a chain across two groups are not.
    #[test]
    fn a_chain_inside_one_group_is_reported_and_nothing_else_is() {
        let store = store_named("chains");
        task(&store, "a", &[]);
        task(&store, "b", &["a"]);
        task(&store, "c", &["b"]);
        task(&store, "d", &[]);
        list(&store, "one", &[&["a", "b", "c", "d"]], WorklistStatus::Draft);
        let w = store.worklist("one").unwrap();
        let lines = chains(&store, &w, None);
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert!(lines[0].contains("a → b → c") && lines[0].contains("3 turns"), "{lines:?}");
        assert!(chains(&store, &w, Some("zzz")).is_empty(), "a task in no such group");

        list(&store, "two", &[&["a", "d"], &["b", "c"]], WorklistStatus::Draft);
        let w = store.worklist("two").unwrap();
        let lines = chains(&store, &w, None);
        assert_eq!(lines.len(), 1, "only the b → c in group 2: {lines:?}");
        assert!(lines[0].starts_with("group 2:") && lines[0].contains("b → c"), "{lines:?}");
    }

    /// `wsp-870`: a list is something to rest on, finished when it is done —
    /// but not one that holds the row, or waits on a list that does.
    #[test]
    fn a_list_can_be_rested_on_unless_it_needs_the_row_to_finish() {
        let s = store_named("lists");
        task(&s, "t-1", &[]);
        task(&s, "t-2", &[]);
        list(&s, "mine", &[&["t-1"]], WorklistStatus::Running);
        list(&s, "other", &[&["t-2"]], WorklistStatus::Draft);
        list(&s, "later", &[], WorklistStatus::Draft);
        let mut later = s.worklist("later").unwrap();
        later.after = vec!["mine".into()];
        s.save_worklist(&later).unwrap();

        assert_eq!(after(&s, &["t-1", "mine"], &[]), 1, "its own list");
        assert_eq!(after(&s, &["t-1", "later"], &[]), 1, "a list that waits on its own");
        assert_eq!(after(&s, &["t-1", "other"], &[]), 0);
        assert_eq!(edges(&s, "t-1"), ["other"]);
        assert!(!landed(&s, &mut None, "other"));
        let mut other = s.worklist("other").unwrap();
        let mut groups = other.groups();
        groups[0].members.push("t-1".into());
        assert!(refuse_membership(&s, &other, &groups).is_err(), "nor does it join the list it rests on");
        other.set_status(WorklistStatus::Done);
        s.save_worklist(&other).unwrap();
        assert!(landed(&s, &mut None, "other"));
    }

    /// `wsp-870`: nor a row that only starts or lands once this one has — one
    /// a later list holds, or one whose list waits on this one's.
    #[test]
    fn a_row_or_list_that_needs_the_row_to_finish_is_refused() {
        let s = store_named("never");
        for id in ["a-1", "a-2", "a-3", "b-1", "c-1", "c-2"] {
            task(&s, id, &[]);
        }
        list(&s, "run", &[&["a-2"], &["a-1", "a-3"]], WorklistStatus::Running);
        list(&s, "successor", &[&["b-1"]], WorklistStatus::Draft);
        let mut successor = s.worklist("successor").unwrap();
        successor.after = vec!["run".into()];
        s.save_worklist(&successor).unwrap();
        let a1 = s.find_task("a-1").unwrap();

        let why = refuse(&s, &a1, &["b-1".into()]).unwrap_err();
        assert!(why.contains("`run` holds a-1"), "{why}");
        assert!(refuse(&s, &a1, &["a-2".into()]).is_ok(), "its own list, an earlier group");
        assert!(refuse(&s, &a1, &["a-3".into()]).is_ok(), "its own list, the same group");

        // Two members naming each other's list.
        list(&s, "other", &[&["c-1"], &["c-2"]], WorklistStatus::Running);
        let mut a3 = s.find_task("a-3").unwrap();
        a3.set_status(Status::Doing);
        a3.after = vec!["other".into()];
        s.save_task(&a3).unwrap();
        let c2 = s.find_task("c-2").unwrap();
        assert!(refuse(&s, &c2, &["run".into()]).is_err(), "run waits on the list holding c-2");
        assert!(refuse(&s, &c2, &["a-1".into()]).is_ok(), "a-1 does not wait for a-3");
        let c1 = s.find_task("c-1").unwrap();
        assert!(refuse(&s, &c1, &["a-3".into()]).is_err(), "a-3 waits on the list holding c-1");
    }

    fn after(store: &Store, words: &[&str], flags: &[(&str, &str)]) -> i32 {
        run(store, &Args::synth("after", words, flags))
    }

    fn edges(store: &Store, id: &str) -> Vec<String> {
        store.find_task(id).unwrap().after
    }

    #[test]
    fn the_edge_is_written_on_the_task_and_comes_back_in_its_json() {
        let s = store_named("1");
        task(&s, "t-1", &[]);
        task(&s, "t-2", &[]);
        task(&s, "t-3", &[]);
        assert_eq!(after(&s, &["t-3", "t-1", "t-2,t-1"], &[]), 0);
        assert_eq!(edges(&s, "t-3"), ["t-1", "t-2"], "in the order typed, once each");
        let t = s.find_task("t-3").unwrap();
        assert_eq!(t.json()["after"], json!(["t-1", "t-2"]), "show --json reads Task::json");
        assert!(t.render().contains("after:"), "on disk, in the frontmatter");
        // Replaces, never appends: the line typed is the whole answer.
        assert_eq!(after(&s, &["t-3", "t-2"], &[]), 0);
        assert_eq!(edges(&s, "t-3"), ["t-2"]);
        assert_eq!(after(&s, &["t-3"], &[("clear", "")]), 0);
        assert!(edges(&s, "t-3").is_empty());
        assert!(!s.find_task("t-3").unwrap().render().contains("after:"), "no empty line on a task with none");
    }

    /// `wsp add --after` sets the edge at filing, and refuses a typo before
    /// an id is taken, as `--parent` does.
    #[test]
    fn add_after_files_the_task_resting_on_those_and_refuses_one_that_does_not_exist() {
        let s = store_named("add");
        task(&s, "t-1", &[]);
        task(&s, "t-2", &[]);
        let add = |title: &str, on: &str| {
            crate::cmd_task::add(&s, &Args::synth("add", &[title], &[("inbox", ""), ("after", on)]))
        };
        assert_eq!(add("rests", "t-1,t-2"), 0);
        let t = s.tasks().into_iter().find(|t| t.title == "rests").expect("filed");
        assert_eq!(t.after, ["t-1", "t-2"]);
        assert_eq!(add("nowhere", "t-404"), 1);
        assert!(!s.tasks().iter().any(|t| t.title == "nowhere"), "refused, and nothing filed");
    }

    #[test]
    fn a_task_cannot_rest_on_itself() {
        let s = store_named("2");
        task(&s, "t-1", &[]);
        assert_eq!(after(&s, &["t-1", "t-1"], &[]), 1);
        assert!(edges(&s, "t-1").is_empty());
    }

    #[test]
    fn an_edge_to_a_task_that_does_not_exist_is_refused() {
        let s = store_named("3");
        task(&s, "t-1", &[]);
        assert_eq!(after(&s, &["t-1", "t-404"], &[]), 1);
        assert!(edges(&s, "t-1").is_empty());
    }

    #[test]
    fn an_edge_that_closes_a_cycle_is_refused_and_names_it() {
        let s = store_named("4");
        task(&s, "t-1", &[]);
        task(&s, "t-2", &["t-1"]);
        task(&s, "t-3", &["t-2"]);
        let t1 = s.find_task("t-1").unwrap();
        let why = refuse(&s, &t1, &["t-3".into()]).unwrap_err();
        assert!(why.contains("t-1 → t-3 → t-2 → t-1"), "{why}");
        assert_eq!(after(&s, &["t-1", "t-3"], &[]), 1);
        assert!(edges(&s, "t-1").is_empty());
    }

    /// Ed's trade (§19.8): wsp-142 rests on wsp-143 in one list and the two
    /// sit the other way round in another, so the edge is refused naming the
    /// list where it does not fit.
    #[test]
    fn an_edge_on_a_task_in_a_later_group_is_refused_naming_the_list() {
        let s = store_named("5");
        task(&s, "t-142", &[]);
        task(&s, "t-143", &[]);
        list(&s, "runs-itself", &[&["t-143"], &["t-142"]], WorklistStatus::Draft);
        list(&s, "process", &[&["t-142"], &["t-143"]], WorklistStatus::Draft);
        let t = s.find_task("t-142").unwrap();
        let why = refuse(&s, &t, &["t-143".into()]).unwrap_err();
        assert!(why.contains("`process`") && why.contains("group 2"), "{why}");
        assert_eq!(after(&s, &["t-142", "t-143"], &[]), 1);
    }

    #[test]
    fn a_same_group_edge_is_refused_once_the_run_has_started_that_group() {
        let s = store_named("6");
        task(&s, "t-1", &[]);
        task(&s, "t-2", &[]);
        task(&s, "t-3", &[]);
        task(&s, "t-4", &[]);
        list(&s, "run", &[&["t-1", "t-2"], &["t-3", "t-4"]], WorklistStatus::Running);
        let why = refuse(&s, &s.find_task("t-2").unwrap(), &["t-1".into()]).unwrap_err();
        assert!(why.contains("`run`") && why.contains("started"), "{why}");
        // A group the run has not reached is still being composed.
        assert!(refuse(&s, &s.find_task("t-4").unwrap(), &["t-3".into()]).is_ok());
        // And a cross-group edge may change at any time: it only changes the picture.
        assert!(refuse(&s, &s.find_task("t-3").unwrap(), &["t-1".into()]).is_ok());
    }

    #[test]
    fn taking_a_same_group_edge_away_in_a_started_group_is_refused_too() {
        let s = store_named("7");
        task(&s, "t-1", &[]);
        task(&s, "t-2", &["t-1"]);
        list(&s, "run", &[&["t-1", "t-2"]], WorklistStatus::Running);
        assert_eq!(after(&s, &["t-2"], &[("clear", "")]), 1);
        assert_eq!(edges(&s, "t-2"), ["t-1"]);
    }

    /// The edge is the task's and the list only reads it: one to a task the
    /// list does not hold is carried, not refused.
    #[test]
    fn an_edge_off_the_list_is_kept_and_not_refused() {
        let s = store_named("8");
        task(&s, "t-1", &[]);
        task(&s, "t-9", &[]);
        list(&s, "run", &[&["t-1"]], WorklistStatus::Running);
        assert_eq!(after(&s, &["t-1", "t-9"], &[]), 0);
        assert_eq!(edges(&s, "t-1"), ["t-9"]);
        let w = s.worklist("run").unwrap();
        let tasks = s.tasks();
        assert_eq!(of_group(&tasks, &w.groups()[0]).get("t-1"), Some(&vec!["t-9".to_string()]));
        assert!(waiting(&s, &w.groups()[0]).is_empty(), "the run ignores an edge off the list");
    }

    #[test]
    fn a_list_edit_that_puts_a_rested_on_task_later_is_refused() {
        let s = store_named("9");
        task(&s, "t-1", &[]);
        task(&s, "t-2", &["t-1"]);
        list(&s, "plan", &[&["t-1"], &["t-2"]], WorklistStatus::Draft);
        let w = s.worklist("plan").unwrap();
        let swapped = vec![
            Group { members: vec!["t-2".into()], ..Group::default() },
            Group { members: vec!["t-1".into()], ..Group::default() },
        ];
        let why = refuse_membership(&s, &w, &swapped).unwrap_err();
        assert!(why.contains("t-2 rests on t-1") && why.contains("`plan`"), "{why}");
        // Into one group is in order: it becomes a hold.
        let together = vec![Group { members: vec!["t-1".into(), "t-2".into()], ..Group::default() }];
        assert!(refuse_membership(&s, &w, &together).is_ok());
    }

    #[test]
    fn a_member_joining_a_started_group_with_a_hold_in_it_is_refused() {
        let s = store_named("10");
        task(&s, "t-1", &[]);
        task(&s, "t-2", &["t-1"]);
        list(&s, "run", &[&["t-1"]], WorklistStatus::Running);
        let w = s.worklist("run").unwrap();
        let joined = vec![Group { members: vec!["t-1".into(), "t-2".into()], ..Group::default() }];
        let why = refuse_membership(&s, &w, &joined).unwrap_err();
        assert!(why.contains("group 1") && why.contains("started"), "{why}");
        // The same member joining as a group of its own is a cross-group edge.
        let next = vec![
            Group { members: vec!["t-1".into()], ..Group::default() },
            Group { members: vec!["t-2".into()], ..Group::default() },
        ];
        assert!(refuse_membership(&s, &w, &next).is_ok());
    }

    #[test]
    fn after_on_a_row_with_a_running_leg_says_the_leg_runs_on_and_no_other_starts() {
        use crate::legs::{Leg, State};
        let s = store_named("legs-said");
        task(&s, "t-1", &[]);
        task(&s, "t-2", &["t-1"]);
        let mut t = s.find_task("t-2").unwrap();
        let running = Leg { state: State::Running, pane: Some("cpd-1".into()), ..Leg::pending("move", "move it") };
        crate::legs::write(&mut t, &[running, Leg::pending("time", "time it")]);
        let said = legs_said(&s, &t).join("\n");
        assert!(said.starts_with("leg move of t-2 is running in cpd-1 and runs on"), "{said}");
        assert!(said.contains("nor this one again") && said.contains("until each of t-1 has landed"), "{said}");

        t.after.clear();
        assert!(legs_said(&s, &t)[0].ends_with("so no leg is held"));
    }

    #[test]
    fn after_on_a_row_with_a_running_piece_says_the_piece_runs_on_and_no_other_opens() {
        use crate::pieces::{Piece, Record, State};
        let s = store_named("pieces-said");
        task(&s, "t-1", &[]);
        task(&s, "t-2", &["t-1"]);
        let mut t = s.find_task("t-2").unwrap();
        let running = Piece { state: State::Running, pane: Some("cpd-1".into()), ..Piece::pending(1, "move it", 1) };
        let rec = Record { pieces: vec![running, Piece::pending(2, "time it", 1)], ..Default::default() };
        crate::pieces::write(&mut t, &rec);
        let said = pieces_said(&s, &t).join("\n");
        assert!(said.starts_with("piece 1 of t-2 is running in cpd-1 and runs on"), "{said}");
        assert!(said.contains("opens no other piece") && said.contains("until each of t-1 has landed"), "{said}");

        t.after.clear();
        assert!(pieces_said(&s, &t)[0].ends_with("so no piece is held"));

        let mut idle = s.find_task("t-2").unwrap();
        crate::pieces::write(&mut idle, &Record { pieces: vec![Piece::pending(1, "move it", 1)], ..Default::default() });
        assert_eq!(pieces_said(&s, &idle), ["the run opens no piece of t-2 until each of t-1 has landed or finished"]);
    }

    #[test]
    fn a_member_waits_on_a_same_group_member_until_it_lands() {
        let s = store_named("11");
        task(&s, "t-1", &[]);
        task(&s, "t-2", &["t-1"]);
        list(&s, "run", &[&["t-1", "t-2"]], WorklistStatus::Running);
        let g = s.worklist("run").unwrap().groups().remove(0);
        assert_eq!(waiting(&s, &g).get("t-2"), Some(&vec!["t-1".to_string()]));

        // Going is not landed: a hold is on the trunk, not on the status.
        let mut t1 = s.find_task("t-1").unwrap();
        t1.status_raw = "doing".into();
        crate::log::note(&s, &mut t1, "wsp: something else").unwrap();
        assert!(waiting(&s, &g).contains_key("t-2"));
        crate::log::note(&s, &mut t1, &format!("{} 1234567abc on master", crate::repair::LANDED)).unwrap();
        assert!(waiting(&s, &g).is_empty(), "landed is the whole test");
    }

    #[test]
    fn a_member_waits_on_a_row_a_held_list_holds() {
        let s = store_named("12");
        task(&s, "t-1", &[]);
        task(&s, "t-2", &["t-1"]);
        list(&s, "other", &[&["t-1"]], WorklistStatus::Held);
        list(&s, "run", &[&["t-2"]], WorklistStatus::Running);
        let g = s.worklist("run").unwrap().groups().remove(0);
        assert_eq!(waiting(&s, &g).get("t-2"), Some(&vec!["t-1".to_string()]));
    }
}
