//! A row at `review` that nothing is owed on closes itself: `wsp-547`.
//!
//! `review` is where a member waits for the person's `wsp done`, and the person
//! rarely reviews rows directly: 508 sat there on 2026-11-09, and the fleet
//! watch closed 467 of them by hand. Each held its tree until `done`, so the
//! barrier was also a disk leak.
//!
//! **The rule**, read by the daemon's tick, closes a row (`done`, logged as
//! `closed by the run: landed, verified, nothing owed`) when all of these hold:
//!
//! 1. its work has landed — [`crate::after::landed`], no commit off the trunk;
//! 2. its newest verification holds, or it is on no list and was never verified;
//! 3. every list that holds it is complete (finished);
//! 4. nothing is owed on it: no open message about it (a person item, an ask,
//!    a flag, a block) and no `hold-review` mark;
//! 5. it has sat quiet for the project's period — 24 hours unless
//!    `wsp review --auto-close off|<hours>` says otherwise.
//!
//! **The row's own seat does not keep it, and is ended first** (`wsp-1069`).
//! A member or verifier seat left standing after the verdict is ended as `wsp
//! done` ends one, where it reads idle and no turn has begun at it inside the
//! quiet period; wsp's own notice that it was left running, or kept until a
//! set time, is not something owed. A seat mid-turn, unreadable, on a prompt, behind its own ask or
//! holding a governor post is left, and the row waits.
//!
//! Anything else stays at review for a person. A row the person marked keep —
//! a flag on it, or `wsp review <id> … --hold-review` — never closes itself.
//! `wsp reopen` undoes either kind of close.
//!
//! **One commit per batch**: every row the tick closes is written, and the
//! store is committed once. What it closed is appended to `auto-closed.log` in
//! the state directory, and `wsp yours` counts the lines since the person last
//! looked (`wsp yours --closed`).

use crate::cmd_task::{standing_as, Standing};
use crate::cycle::Seats;
use crate::message::{Message, Party};
use crate::model::{Status, Task, WorklistStatus};
use crate::place::State;
use crate::store::Store;
use crate::util;
use crate::worklist::Repos;

/// The tag `--hold-review` leaves: the person wants this row kept at review.
pub const HOLD: &str = "hold-review";

/// The quiet period when the project says nothing, in hours.
pub const DEFAULT_HOURS: i64 = 24;

/// The line a close leaves on the row and in `cycle.log`.
pub const REASON: &str = "closed by the run: landed, verified, nothing owed";

const RECORD: &str = "auto-closed.log";
const LOOKED: &str = "auto-closed.looked";

/// The quiet period, in hours, for a row of this project — its own setting,
/// else the nearest ancestor's, else the default. `None` is `off`.
pub fn hours(store: &Store, project: Option<&str>) -> Option<i64> {
    let index = crate::resolve::Index::new(store.projects());
    let mut chain: Vec<String> = project.map(str::to_string).into_iter().collect();
    if let Some(p) = project {
        chain.extend(index.ancestors(p));
    }
    for id in chain {
        let Some(p) = store.project(&id) else { continue };
        let word = p.auto_close.trim().to_ascii_lowercase();
        match word.as_str() {
            "" => continue,
            "off" => return None,
            n => return n.parse::<i64>().ok().filter(|h| *h >= 0).or(Some(DEFAULT_HOURS)),
        }
    }
    Some(DEFAULT_HOURS)
}

/// Why this row stays at review, or `Ok(())` when the run may close it. `now`
/// is epoch seconds, so the quiet period is tested without a clock.
#[cfg(test)]
pub fn due(store: &Store, tasks: &[Task], t: &Task, now: i64) -> Result<(), String> {
    due_in(store, tasks, &mut Pass::default(), t, now)
}

/// What a pass over every row at review reads once and keeps (`wsp-665`).
///
/// A row asked alone looked through every list's groups, parsed afresh, for
/// its own id (175 lists × 166 rows, 29,000 parses: 25 of the 34 s the pass
/// took in a debug build against the live store), read all the messages to keep
/// the few about it (40 ms a row), and started a fresh [`Repos`], which asked
/// git again what each project's roots resolve to (`rev-parse`, `worktree list`,
/// the trunk's branch). One reading of each for the pass says the same.
#[derive(Default)]
struct Pass {
    /// Each row's lists: id and status, from one walk of every list's groups.
    on_lists: Option<std::collections::BTreeMap<String, Vec<(String, WorklistStatus)>>>,
    repos: Option<Repos>,
    /// Ids of the tasks something open is raised about.
    open_about: Option<std::collections::BTreeSet<String>>,
}

fn due_in(store: &Store, tasks: &[Task], pass: &mut Pass, t: &Task, now: i64) -> Result<(), String> {
    if t.status() != Status::Review {
        return Err("it is not at review".into());
    }
    if t.tags.iter().any(|g| g == HOLD) {
        return Err("the person marked it to keep (--hold-review)".into());
    }
    let Some(hours) = hours(store, t.project.as_deref()) else {
        return Err("its project has auto-close off".into());
    };
    let since = crate::util::epoch_of(&t.updated);
    if since == 0 || now - since < hours * 3600 {
        return Err(format!("it has not been quiet for {hours}h"));
    }
    let on_lists = pass.on_lists.get_or_insert_with(|| {
        let mut m: std::collections::BTreeMap<String, Vec<(String, WorklistStatus)>> = Default::default();
        for w in store.worklists() {
            let mut members: Vec<String> = w.groups().iter().flat_map(|g| g.members.clone()).collect();
            members.sort();
            members.dedup();
            for id in members {
                m.entry(id).or_default().push((w.id.clone(), w.status()));
            }
        }
        m
    });
    let lists = on_lists.get(&t.id).map(Vec::as_slice).unwrap_or_default();
    if let Some((id, _)) = lists.iter().find(|(_, status)| *status != WorklistStatus::Done) {
        return Err(format!("{id} is not complete"));
    }
    match crate::verification::latest(tasks, &t.id) {
        Some(p) if p.state == crate::verification::State::Holds => {}
        Some(_) => return Err("its newest verification does not hold".into()),
        None if !lists.is_empty() => return Err("it is on a list and was never verified".into()),
        None => {}
    }
    let open = pass.open_about.get_or_insert_with(|| {
        let owed = store.messages().into_values().filter(|m| m.is_open() && !says_left(m));
        owed.filter_map(|m| m.about.task().map(str::to_string)).collect()
    });
    if open.contains(&t.id) {
        // Named as the message is, which a row asked alone finds by id.
        let owed = crate::message::about_task(store, &t.id).into_iter().find(|m| m.is_open() && !says_left(m));
        let id = owed.map(|m| m.id).unwrap_or_default();
        return Err(format!("{id} is open about it"));
    }
    if !crate::after::landed(store, &mut pass.repos, &t.id) {
        return Err("its branch has commits the trunk lacks".into());
    }
    Ok(())
}

/// wsp's notice, filed on a row, that the row's **own** member or verifier
/// seat is left running, or that its member seat is kept until a set time
/// ([`crate::ending`]'s three sentences). It reports a seat this pass or the
/// tick ends, so it is nothing owed on the row.
fn says_left(m: &Message) -> bool {
    let Some(id) = m.about.task() else { return false };
    let member = m.text.contains(&format!("{id}: ")) && m.text.contains(", and its agent (");
    let verifier = m.text.contains(&format!("The verifier of {id} in "));
    let left = (member || verifier) && m.text.contains(" is left running: ");
    m.from == Party::wsp() && (left || member && m.text.contains(" is kept until "))
}

/// A seat of the row's own that is still standing.
struct Own {
    seat: String,
    verifier: bool,
}

/// The row's own member and verifier seats that are still there, or why one of
/// them keeps the row: it is not idle as `wsp done` reads it, a turn began at
/// it since `since`, it waits behind its own ask, or it governs. A leg's seat
/// is the tick's, and a seat bound to another row is that row's.
fn own_seats(store: &Store, seats: &dyn Seats, t: &Task, since: i64) -> Result<Vec<Own>, String> {
    let bindings = store.bindings();
    let elsewhere = |s: &str| bindings.get(s).and_then(|b| b["task_id"].as_str()).is_some_and(|id| id != t.id);
    let there = |s: &str| !elsewhere(s) && !seats.absent(s);
    let mut members: std::collections::BTreeSet<String> =
        crate::cmd_task::standing_on(store, &t.id, &there).into_iter().collect();
    members.extend(crate::ending::seat_of(store, &t.id).filter(|s| there(s)));
    let mut own: Vec<Own> = members.into_iter().map(|seat| Own { seat, verifier: false }).collect();
    for p in crate::verification::passes(t) {
        let Some(seat) = p.pane.clone().filter(|s| p.standing() && there(s)) else { continue };
        if !own.iter().any(|o| o.seat == seat) {
            own.push(Own { seat, verifier: true });
        }
    }
    if own.is_empty() {
        return Ok(own);
    }
    let asks = crate::waiting::Asks::read(store);
    let governors = store.governors();
    for Own { seat, .. } in &own {
        if let Some(scope) = crate::place::governs(&governors, &crate::place::Seat::new(seat.as_str())) {
            return Err(format!("{seat} governs {scope}"));
        }
        if standing_as(seats, seat) != Standing::Idle {
            return Err(format!("{seat} is not idle"));
        }
        if crate::waiting::reading(seats.state(seat), &asks, &Default::default(), seat, &t.id).is_some() {
            return Err(format!("{seat} is waiting on an answer"));
        }
        // A backend that cannot say does not hold it: the seat reads idle and
        // the row has been quiet for the whole period.
        if seats.state(seat) == Some(State::Idle) && seats.turn_began_since(store, seat, since) == Some(true) {
            return Err(format!("a turn began at {seat} inside the quiet period"));
        }
    }
    Ok(own)
}

/// End a due row's leftover seats and say which. `false` keeps the row: a seat
/// of its own is in use, or ending one failed — said on the row, which starts
/// the quiet period again before it is tried once more.
fn end_leftovers(store: &Store, seats: &dyn Seats, id: &str, now: i64) -> bool {
    let Some(t) = store.task(id) else { return false };
    let hours = hours(store, t.project.as_deref()).unwrap_or(DEFAULT_HOURS);
    let Ok(own) = own_seats(store, seats, &t, now - hours * 3600) else { return false };
    let mut ended = Vec::new();
    let mut failed = Vec::new();
    for Own { seat, verifier } in own {
        // A verifier's goes through its pass, so the pass is written ended.
        let ending = match verifier {
            true => crate::ending::verifier_ended(store, seats, &seat, id),
            false => {
                let why = format!("auto-close of {id}: its verification holds and the seat is idle");
                crate::cycle::despawn_seat_because(&seat, &why)
            }
        };
        match ending {
            Ok(()) => {
                crate::ending::forget_exit(store, &seat);
                let kind = if verifier { "verifier" } else { "member" };
                ended.push(format!("{seat} ({kind})"));
            }
            Err(why) => failed.push(format!("{seat} — {}", util::truncate(&crate::ending::why_not_ended(why.trim()), 200))),
        }
    }
    let mut lines = Vec::new();
    if !ended.is_empty() {
        lines.push(format!("wsp: auto-close ended {}, idle past {hours}h", ended.join(", ")));
    }
    if !failed.is_empty() {
        lines.push(format!("wsp: auto-close could not end {}, so the row stays at review", failed.join("; ")));
    }
    if !lines.is_empty() {
        // Read again: a real despawn writes its release on the row.
        store.locked(|| {
            let Some(mut t) = store.task(id) else { return };
            for line in &lines {
                t.log(line);
            }
            if !failed.is_empty() {
                t.touch();
            }
            let _ = store.save_task(&t);
        });
        for line in &lines {
            crate::store::log_line(store, &format!("{id}: {}", line.trim_start_matches("wsp: ")));
        }
    }
    failed.is_empty()
}

/// Let go of what still names a closed row's seats, as `wsp done` does.
fn release(store: &Store, seats: &dyn Seats, id: &str) {
    for seat in crate::cmd_task::standing_on(store, id, &|_| true) {
        store.clear_binding(&seat);
    }
    if store.claims().contains_key(id) {
        seats.hand_off(store, id, None, "done");
    }
}

/// Every row [`due`] at `now`, in id order.
pub fn rows_due(store: &Store, now: i64) -> Vec<String> {
    let tasks = store.tasks();
    let mut pass = Pass::default();
    let mut out: Vec<String> = tasks
        .iter()
        .filter(|t| t.status() == Status::Review && due_in(store, &tasks, &mut pass, t, now).is_ok())
        .map(|t| t.id.clone())
        .collect();
    out.sort();
    out
}

/// Close the rows [`rows_due`] names: each one's leftover seats ended
/// ([`end_leftovers`]), each written, the store committed once, the trees swept
/// as `wsp done` does, and the batch recorded. Returns the ids.
pub fn close_due(store: &Store, now: i64) -> Vec<String> {
    let rows = rows_due(store, now);
    if rows.is_empty() {
        return rows;
    }
    close_rows(store, crate::cycle::seats(), rows, now)
}

fn close_rows(store: &Store, seats: &dyn Seats, mut rows: Vec<String>, now: i64) -> Vec<String> {
    // Outside the lock: a despawn is a process of its own that takes it.
    rows.retain(|id| end_leftovers(store, seats, id, now));
    if rows.is_empty() {
        return rows;
    }
    let mut closed = Vec::new();
    store.locked(|| {
        for id in &rows {
            // Read again under the lock: a person's note or a sent-back row
            // since the look is theirs.
            let Some(mut t) = store.task(id) else { continue };
            if t.status() != Status::Review {
                continue;
            }
            t.set_status(Status::Done);
            t.log(&format!("→ done ({REASON})"));
            if store.save_task(&t).is_ok() {
                closed.push(id.clone());
            }
        }
    });
    if closed.is_empty() {
        return closed;
    }
    for id in &closed {
        release(store, seats, id);
    }
    store.git_commit(&format!("wsp: {} row(s) at review closed by the run: {}", closed.len(), closed.join(" ")));
    record(store, &closed);
    crate::store::log_line(store, &format!("{REASON}: {}", closed.join(" ")));
    for line in crate::cmd_checkout::closed_lines(&crate::cmd_checkout::sweep_closed(store, &closed, false)) {
        crate::store::log_line(store, &format!("{line}: {REASON}"));
    }
    closed
}

/// The daemon's step.
pub fn tidy(store: &Store) {
    close_due(store, util::epoch_secs());
}

fn record(store: &Store, ids: &[String]) {
    use std::io::Write;
    let at = util::now_iso();
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(store.state_file(RECORD)) {
        for id in ids {
            let _ = writeln!(f, "{at} {id}");
        }
    }
}

/// `(stamp, id)` for every row the run has closed, oldest first.
pub fn closed_rows(store: &Store) -> Vec<(String, String)> {
    let text = std::fs::read_to_string(store.state_file(RECORD)).unwrap_or_default();
    text.lines().filter_map(|l| l.split_once(' ')).map(|(a, b)| (a.to_string(), b.trim().to_string())).collect()
}

/// What the run has closed since the person last looked.
pub fn unseen(store: &Store) -> Vec<(String, String)> {
    let looked = std::fs::read_to_string(store.state_file(LOOKED)).unwrap_or_default();
    let looked = looked.trim();
    closed_rows(store).into_iter().filter(|(at, _)| looked.is_empty() || at.as_str() > looked).collect()
}

/// The person has looked: nothing is unseen until the run closes another.
pub fn looked(store: &Store) {
    let _ = std::fs::write(store.state_file(LOOKED), util::now_iso());
}

/// `wsp review --auto-close off|<hours> [-p project]` — the project's quiet
/// period. The project is the one named, else the one the cwd is in.
pub fn set_setting(store: &Store, word: &str, project: Option<&str>) -> Result<String, String> {
    let w = word.trim().to_ascii_lowercase();
    if w != "off" && w.parse::<i64>().is_err_and(|_| true) || w.starts_with('-') {
        return Err(format!("wsp review --auto-close takes `off` or a number of hours, not `{word}`"));
    }
    let index = crate::resolve::Index::new(store.projects());
    let id = match project {
        Some(p) => index.find(p).map(|f| f.id.clone()).ok_or_else(|| format!("no project matching `{p}`"))?,
        None => return Err("name the project: wsp review --auto-close off|<hours> -p <project>".into()),
    };
    let mut p = store.project(&id).ok_or_else(|| format!("no project {id}"))?;
    p.auto_close = if w == "24" { String::new() } else { w.clone() };
    store.save_project(&p).map_err(|e| e.to_string())?;
    store.git_commit(&format!("wsp: {id} auto-close {w}"));
    Ok(match w.as_str() {
        "off" => format!("{id}: rows at review no longer close themselves"),
        h => format!("{id}: a row at review closes itself after {h}h quiet, once landed, verified and owed nothing"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Group, Project, Worklist};
    use crate::verification::{self, Pass, State};

    const DAY: i64 = 86_400;

    /// A store with project `p` and a row `p-001` at review, last written long
    /// ago; no repository, so it is as landed as it will ever be.
    fn at_review(name: &str) -> (util::Isolated, Store) {
        let env = util::isolated(&format!("auto-close-{name}"));
        let store = Store::open();
        store.save_project(&Project::new("p")).unwrap();
        let mut t = Task::new("a row", "p-001");
        t.project = Some("p".into());
        t.set_status(Status::Review);
        t.updated = util::iso_at(util::epoch_secs() - 3 * DAY);
        store.save_task(&t).unwrap();
        (env, store)
    }

    fn row(store: &Store) -> Task {
        store.task("p-001").unwrap()
    }

    fn why(store: &Store) -> Result<(), String> {
        due(store, &store.tasks(), &row(store), util::epoch_secs())
    }

    /// `wsp-665`: the pass shares one read of the lists and one memo of the
    /// trunks, and says what asking each row alone says — a row on an unfinished
    /// list is kept and the others are not, whatever order they come in.
    #[test]
    fn the_pass_over_every_row_says_what_asking_each_row_alone_says() {
        let (_env, store) = at_review("pass");
        for n in 2..=4 {
            let mut t = Task::new("a row", &format!("p-00{n}"));
            t.project = Some("p".into());
            t.set_status(Status::Review);
            t.updated = util::iso_at(util::epoch_secs() - 3 * DAY);
            store.save_task(&t).unwrap();
        }
        let mut w = Worklist::new("l", "a list");
        w.set_groups(&[Group { members: vec!["p-003".into()], ..Default::default() }]);
        w.set_status(WorklistStatus::Running);
        store.save_worklist(&w).unwrap();
        let now = util::epoch_secs();
        let tasks = store.tasks();
        let alone: Vec<String> =
            tasks.iter().filter(|t| due(&store, &tasks, t, now).is_ok()).map(|t| t.id.clone()).collect();
        assert_eq!(alone, ["p-001", "p-002", "p-004"], "p-003 is on a list that is not complete");
        assert_eq!(rows_due(&store, now), alone);
    }

    /// `wsp-665`'s before and after, on the live store and read-only: every row
    /// at review asked alone (a fresh list read and a fresh trunk memo per row,
    /// as the tick did) against the pass as it is now, with the wall time and
    /// the git processes of each. Not run with the suite:
    /// `cargo test auto_close::tests::the_pass_on_the_live_store -- --ignored --nocapture`
    #[test]
    #[ignore = "reads the live store, to measure"]
    fn the_pass_on_the_live_store() {
        // `Store::open` refuses the live store in a test, on purpose; this reads it and writes nothing.
        let store = Store::at(util::home().join("wsp"), Store::default_state());
        let now = util::epoch_secs();
        let git = || wsp_base::calls::drain_children().0.get("git").map(|g| g.0).unwrap_or(0);
        let lap = |what: &str, began: std::time::Instant| eprintln!("  {what}: {} ms", began.elapsed().as_millis());
        // As the daemon runs it: inside one `steady`, the store is walked once.
        let (before, after) = store.steady(|| {
            let began = std::time::Instant::now();
            let tasks = store.tasks();
            lap(&format!("store.tasks() the first time ({} tasks)", tasks.len()), began);
            let began = std::time::Instant::now();
            let _ = store.tasks();
            lap("store.tasks() the second time", began);
            let _ = git();
            let began = std::time::Instant::now();
            let before: Vec<String> = tasks
                .iter()
                .filter(|t| t.status() == Status::Review && due(&store, &tasks, t, now).is_ok())
                .map(|t| t.id.clone())
                .collect();
            let (before_ms, before_git) = (began.elapsed().as_millis(), git());
            let began = std::time::Instant::now();
            let after = rows_due(&store, now);
            let (after_ms, after_git) = (began.elapsed().as_millis(), git());
            eprintln!(
                "auto-close pass over {} rows at review: before {before_ms} ms, {before_git} git · after {after_ms} ms, {after_git} git",
                tasks.iter().filter(|t| t.status() == Status::Review).count(),
            );
            (before, after)
        });
        // Not asserted equal: the live store moves between the two passes (a message answered, a row landed).
        eprintln!("  before due {before:?}, after due {after:?}");
    }

    fn verdict(store: &Store, state: State) {
        let mut t = row(store);
        let updated = t.updated.clone();
        let mut pass = Pass::opened(None, None);
        pass.state = state;
        verification::write(&mut t, &[pass]);
        t.updated = updated;
        store.save_task(&t).unwrap();
    }

    fn on_list(store: &Store, status: WorklistStatus) {
        let mut w = Worklist::new("l", "a list");
        w.set_groups(&[Group { members: vec!["p-001".into()], ..Default::default() }]);
        w.set_status(status);
        store.save_worklist(&w).unwrap();
    }

    #[test]
    fn a_landed_row_on_no_list_never_verified_and_quiet_closes() {
        let (_env, store) = at_review("plain");
        assert_eq!(why(&store), Ok(()));
        assert_eq!(rows_due(&store, util::epoch_secs()), ["p-001"]);
    }

    #[test]
    fn a_row_not_at_review_is_left_alone() {
        let (_env, store) = at_review("status");
        let mut t = row(&store);
        t.set_status(Status::Doing);
        t.updated = util::iso_at(util::epoch_secs() - 3 * DAY);
        store.save_task(&t).unwrap();
        assert!(why(&store).is_err());
    }

    #[test]
    fn a_row_with_commits_the_trunk_lacks_stays() {
        let (env, store) = at_review("landed");
        let repo = env.path("repo");
        std::fs::create_dir_all(&repo).unwrap();
        crate::testkit::repo(&repo);
        let git = |dir: &std::path::Path, a: &[&str]| {
            assert!(std::process::Command::new("git").arg("-C").arg(dir).args(a).output().unwrap().status.success(), "{a:?}");
        };
        git(&repo, &["commit", "--allow-empty", "--quiet", "-m", "first"]);
        let mut p = store.project("p").unwrap();
        p.roots = vec![repo.display().to_string()];
        store.save_project(&p).unwrap();
        let dir = repo.join(".worktrees/p-001");
        git(&repo, &["worktree", "add", "--quiet", "-b", "p-001", &dir.display().to_string(), "master"]);
        assert_eq!(why(&store), Ok(()), "a branch level with the trunk is landed");
        std::fs::write(dir.join("w.txt"), "work\n").unwrap();
        git(&dir, &["add", "w.txt"]);
        git(&dir, &["commit", "--quiet", "-m", "work"]);
        assert!(why(&store).unwrap_err().contains("trunk lacks"), "{:?}", why(&store));
        git(&repo, &["merge", "--quiet", "--ff-only", "p-001"]);
        assert_eq!(why(&store), Ok(()));
    }

    #[test]
    fn verification_must_hold_and_a_list_member_must_have_one() {
        let (env, store) = at_review("verified");
        verdict(&store, State::Blocks);
        assert!(why(&store).unwrap_err().contains("verification"), "a block closed the row");
        verdict(&store, State::Holds);
        assert_eq!(why(&store), Ok(()));
        drop(env);

        let (_env, store) = at_review("listed");
        on_list(&store, WorklistStatus::Done);
        assert!(why(&store).unwrap_err().contains("never verified"), "an unverified list member closed");
        verdict(&store, State::Holds);
        assert_eq!(why(&store), Ok(()));
    }

    #[test]
    fn every_list_that_holds_the_row_must_be_complete() {
        let (_env, store) = at_review("lists");
        verdict(&store, State::Holds);
        for open in [WorklistStatus::Draft, WorklistStatus::Running, WorklistStatus::Held, WorklistStatus::Parked] {
            on_list(&store, open);
            assert!(why(&store).unwrap_err().contains("not complete"), "{open:?}");
        }
        on_list(&store, WorklistStatus::Done);
        assert_eq!(why(&store), Ok(()));
        let mut other = Worklist::new("m", "another");
        other.set_groups(&[Group { members: vec!["p-001".into()], ..Default::default() }]);
        other.set_status(WorklistStatus::Running);
        store.save_worklist(&other).unwrap();
        assert!(why(&store).unwrap_err().contains("m is not complete"));
    }

    #[test]
    fn an_open_item_about_the_row_holds_it() {
        use crate::message::{About, Kind, Waiting};
        let (_env, store) = at_review("owed");
        assert_eq!(why(&store), Ok(()));
        let q = Message::question(Party::seat("worklist"), Kind::Note, "is this right?", Waiting::new("", "p-001"))
            .about(About::Task("p-001".into()))
            .for_the_person();
        crate::message::raise(&store, &q).unwrap();
        assert!(why(&store).unwrap_err().contains("open about it"), "{:?}", why(&store));
    }

    #[test]
    fn the_quiet_period_is_the_projects_and_off_is_off() {
        let (_env, store) = at_review("quiet");
        let at = |secs_ago: i64| {
            let mut t = row(&store);
            t.updated = util::iso_at(util::epoch_secs() - secs_ago);
            store.save_task(&t).unwrap();
        };
        at(23 * 3600);
        assert!(why(&store).unwrap_err().contains("24h"), "inside the default period");
        at(25 * 3600);
        assert_eq!(why(&store), Ok(()));

        set_setting(&store, "48", Some("p")).unwrap();
        assert!(why(&store).unwrap_err().contains("48h"));
        set_setting(&store, "1", Some("p")).unwrap();
        assert_eq!(why(&store), Ok(()));
        set_setting(&store, "off", Some("p")).unwrap();
        assert!(why(&store).unwrap_err().contains("off"));
        set_setting(&store, "24", Some("p")).unwrap();
        assert_eq!(why(&store), Ok(()), "24 is the default again");
        assert!(set_setting(&store, "soon", Some("p")).is_err());
        assert!(set_setting(&store, "-3", Some("p")).is_err());
    }

    #[test]
    fn a_child_project_takes_its_ancestors_setting() {
        let (_env, store) = at_review("inherit");
        let mut parent = store.project("p").unwrap();
        parent.auto_close = "off".into();
        store.save_project(&parent).unwrap();
        let mut child = Project::new("p-sub");
        child.parent = Some("p".into());
        store.save_project(&child).unwrap();
        assert_eq!(hours(&store, Some("p-sub")), None);
        assert_eq!(hours(&store, None), Some(DEFAULT_HOURS));
    }

    #[test]
    fn a_row_marked_to_keep_never_closes() {
        let (_env, store) = at_review("keep");
        let mut t = row(&store);
        t.tags.push(HOLD.into());
        t.updated = util::iso_at(util::epoch_secs() - 30 * DAY);
        store.save_task(&t).unwrap();
        assert!(why(&store).unwrap_err().contains("keep"));
        assert!(close_due(&store, util::epoch_secs()).is_empty());
        assert_eq!(row(&store).status(), Status::Review);
    }

    /// The close writes `done`, says why on the row, in `cycle.log` and in the
    /// record, and `reopen` sends it back.
    #[test]
    fn the_close_is_logged_recorded_once_and_reopened_by_reopen() {
        let (_env, store) = at_review("close");
        let mut b = Task::new("b", "p-002");
        b.project = Some("p".into());
        b.set_status(Status::Review);
        b.updated = util::iso_at(util::epoch_secs() - 3 * DAY);
        store.save_task(&b).unwrap();

        let closed = close_due(&store, util::epoch_secs());
        assert_eq!(closed, ["p-001", "p-002"]);
        let t = row(&store);
        assert_eq!(t.status(), Status::Done);
        assert!(t.body.contains(REASON), "{}", t.body);
        assert_eq!(closed_rows(&store).len(), 2);
        assert!(close_due(&store, util::epoch_secs()).is_empty(), "a second tick found a row");
        assert_eq!(closed_rows(&store).len(), 2);

        let args = crate::base::args::Args::synth("reopen", &["p-001", "one more thing", "--no-seat"], &[]);
        assert_eq!(crate::cmd_task::reopen(&store, &args), 0);
        assert_eq!(row(&store).status(), Status::Doing);
    }

    #[test]
    fn what_the_run_closed_is_unseen_until_the_person_looks() {
        let (_env, store) = at_review("seen");
        assert!(unseen(&store).is_empty());
        close_due(&store, util::epoch_secs());
        assert_eq!(unseen(&store).len(), 1);
        std::thread::sleep(std::time::Duration::from_millis(1100));
        looked(&store);
        assert!(unseen(&store).is_empty());
        assert_eq!(closed_rows(&store).len(), 1, "the record keeps what was closed");
    }

    /// `--hold-review` on the row's own `wsp review` keeps it; the batch is one
    /// commit in the store, and `wsp yours` counts what the run closed until
    /// `--closed` lists it.
    #[test]
    fn hold_review_keeps_a_row_and_yours_counts_the_closes_once() {
        let (_env, store) = at_review("verb");
        let mut b = Task::new("b", "p-002");
        b.project = Some("p".into());
        b.set_status(Status::Doing);
        store.save_task(&b).unwrap();
        let args = crate::base::args::Args::synth("review", &["p-002", "did it", "--hold-review"], &[("hold-review", "true")]);
        let code = crate::cmd_task::review(&store, &args);
        let kept = store.task("p-002").unwrap();
        if code == 0 {
            assert!(kept.tags.iter().any(|g| g == HOLD), "{:?}", kept.tags);
        }

        let git = |a: &[&str]| {
            let o = std::process::Command::new("git").arg("-C").arg(&store.root).args(a).output().unwrap();
            String::from_utf8_lossy(&o.stdout).to_string()
        };
        git(&["init", "--quiet"]);
        // The store's own commits need an identity of the repository's: on a
        // machine whose git cannot make one up (Linux, empty global config),
        // the batch's commit is refused otherwise. Unsigned for the same reason.
        git(&["config", "user.name", "t"]);
        git(&["config", "user.email", "t@t"]);
        git(&["config", "commit.gpgsign", "false"]);
        git(&["-c", "user.name=t", "-c", "user.email=t@t", "commit", "--allow-empty", "--quiet", "-m", "start"]);
        let before = git(&["rev-list", "--count", "HEAD"]);
        assert_eq!(before.trim(), "1", "the store is a repository for this test");
        let mut c = Task::new("c", "p-003");
        c.project = Some("p".into());
        c.set_status(Status::Review);
        c.updated = util::iso_at(util::epoch_secs() - 3 * DAY);
        store.save_task(&c).unwrap();
        let closed = close_due(&store, util::epoch_secs());
        assert_eq!(closed, ["p-001", "p-003"]);
        let after = git(&["rev-list", "--count", "HEAD"]);
        let n = |s: &str| s.trim().parse::<i64>().unwrap_or(0);
        // The new row's own save is not committed here; the batch is one.
        assert_eq!(n(&after) - n(&before), 1, "{before} -> {after}: the batch is one commit");

        assert_eq!(unseen(&store).len(), 2);
        let args = crate::base::args::Args::synth("yours", &[], &[("json", "true")]);
        assert_eq!(crate::cmd_message::yours(&store, &args), 0);
        let args = crate::base::args::Args::synth("yours", &[], &[("closed", "true")]);
        assert_eq!(crate::cmd_message::yours(&store, &args), 0);
        assert!(unseen(&store).is_empty(), "listing them is looking");
    }

    /// One seat state for every seat, and whether a turn began in the period.
    struct Scripted {
        state: crate::place::State,
        turned: bool,
    }

    const IDLE: Scripted = Scripted { state: crate::place::State::Idle, turned: false };

    impl Seats for Scripted {
        fn state(&self, _seat: &str) -> Option<crate::place::State> {
            Some(self.state)
        }
        fn turn_began_since(&self, _store: &Store, _seat: &str, _since: i64) -> Option<bool> {
            Some(self.turned)
        }
        fn pids(&self, _seat: &str) -> Option<Vec<u32>> {
            Some(vec![101])
        }
        fn running(&self, _pids: &[u32]) -> Vec<u32> {
            Vec::new()
        }
    }

    /// `p-001` landed on a finished list, its verification holding, its member
    /// still bound to `cpd-1` and its verifier's pass still standing in `cpd-2`.
    fn held_with_seats(name: &str) -> (util::Isolated, Store) {
        let (env, store) = at_review(name);
        on_list(&store, WorklistStatus::Done);
        let mut t = row(&store);
        let updated = t.updated.clone();
        let mut p = Pass::opened(None, None);
        p.state = State::Holds;
        p.pane = Some("cpd-2".into());
        verification::write(&mut t, &[p]);
        t.updated = updated;
        store.save_task(&t).unwrap();
        store.set_claim("p-001", serde_json::json!({ "workspace": "cpd-1" }));
        store.set_binding("cpd-1", serde_json::json!({ "task_id": "p-001" }));
        crate::cycle::tests::ENDED.with(|e| e.borrow_mut().clear());
        (env, store)
    }

    fn close(store: &Store, seats: &Scripted) -> Vec<String> {
        let now = util::epoch_secs();
        close_rows(store, seats, rows_due(store, now), now)
    }

    fn despawned() -> Vec<String> {
        crate::cycle::tests::ENDED.with(|e| e.borrow_mut().drain(..).collect())
    }

    #[test]
    fn an_idle_leftover_seat_is_ended_and_the_row_closed_after_the_window() {
        let (_env, store) = held_with_seats("leftover");
        let mut t = row(&store);
        t.updated = util::iso_at(util::epoch_secs() - 3600);
        store.save_task(&t).unwrap();
        assert!(close(&store, &IDLE).is_empty());
        assert!(despawned().is_empty(), "nothing is ended inside the window");

        t.updated = util::iso_at(util::epoch_secs() - 3 * DAY);
        store.save_task(&t).unwrap();
        assert_eq!(close(&store, &IDLE), ["p-001"]);
        assert_eq!(despawned(), ["cpd-1", "cpd-2"]);
        let t = row(&store);
        assert_eq!(t.status(), Status::Done);
        assert!(t.body.contains("auto-close ended cpd-1 (member), cpd-2 (verifier), idle past 24h"), "{}", t.body);
        assert!(!verification::passes(&t)[0].standing(), "the pass says its seat was ended");
        assert!(!store.bindings().contains_key("cpd-1"));
    }

    #[test]
    fn a_seat_in_use_keeps_the_row_open() {
        let (_env, store) = held_with_seats("in-use");
        let working = Scripted { state: crate::place::State::Working, turned: false };
        assert!(close(&store, &working).is_empty(), "mid-turn");
        let turned = Scripted { turned: true, ..IDLE };
        assert!(close(&store, &turned).is_empty(), "a turn inside the period");
        assert!(despawned().is_empty());
        assert_eq!(row(&store).status(), Status::Review);
        assert!(store.bindings().contains_key("cpd-1"));
    }

    /// The sentences are `ending`'s, filed on the row where no seat takes them.
    #[test]
    fn the_notice_that_the_rows_own_seat_is_left_running_owes_nothing() {
        use crate::message::{About, Kind};
        let (_env, store) = at_review("left-notice");
        let notice = |text: &str| {
            let mut m = Message::new(Party::wsp(), Kind::Note, text);
            m.about = About::Task("p-001".into());
            crate::message::raise(&store, &m).unwrap();
        };
        notice("p-001: verification holds at abc1234, and its agent (cpd-1) is left running: a turn began.");
        notice("The verifier of p-001 in cpd-2 is left running: its seat governs x. `wsp despawn --pane cpd-2` is the hand version.");
        notice("p-001: verification holds at abc1234, and its agent (cpd-1) is kept until 2026-11-02T10:00:00Z: a turn began at it after the verdict.");
        assert_eq!(why(&store), Ok(()));
        notice("p-002: verification holds at abc1234, and its agent (cpd-3) is left running: a turn began.");
        assert!(why(&store).unwrap_err().contains("open about it"), "another row's seat is not this one's");
    }
}
