//! A loose row that waits (`wsp after`) and what happens when its waits end
//! (`wsp-853`).
//!
//! A row on no worklist has no run to start it: `wsp after` only stops it
//! starting early. Two rows of 2026-11-29 (compounding-894 → 895) sat for an
//! hour and a half after 894 landed, until Ed asked. So the repair tick reads
//! every such row once: **when every row it waits on has landed**, wsp starts it
//! if its project allows (`auto_start: on`, `wsp project set <p> auto_start=on`),
//! and otherwise tells the project's governor "X's waits have cleared; start it
//! or put it on a list". Either way it says so on the row's log, once.
//!
//! Only a row at `todo`, unclaimed, held by no open list, whose `updated` is
//! within [`FRESH_DAYS`]: a row that has sat that long with its waits met was
//! left on purpose, and the first tick after this shipped must not start every
//! such row in the store.

use crate::cycle::Seats;
use crate::model::{Policy, Status, Task, WorklistStatus};
use crate::store::Store;
use crate::util;
use crate::worklist;

/// The line a row's log carries once its waits have been acted on. Read back as
/// the once-only record.
pub const CLEARED: &str = "wsp: its waits have cleared";

/// How long a row's last write may be ago for its cleared waits to be acted on.
pub const FRESH_DAYS: i64 = 3;

/// What the tick did about one row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Act {
    Started(String),
    Told(String),
}

/// The rows whose waits have cleared and are not yet acted on.
fn due(store: &Store) -> Vec<Task> {
    let lists = store.worklists();
    let claims = store.claims();
    let mut repos = None;
    store
        .tasks_shared()
        .iter()
        .filter(|t| t.status() == Status::Todo && !t.after.is_empty() && !claims.contains_key(&t.id))
        .filter(|t| util::since(&t.updated) < FRESH_DAYS * 86_400)
        .filter(|t| !t.section("Log").unwrap_or_default().lines().any(|l| l.contains(CLEARED)))
        .filter(|t| worklist::open_list_of(&lists, &t.id).is_none())
        // A planned or draft list holds its members too (wsp-890): its own run
        // starts them, in its order, so the row is not loose.
        .filter(|t| !lists.iter().any(|w| w.status() != WorklistStatus::Done && w.groups().iter().any(|g| g.members.contains(&t.id))))
        .filter(|t| t.after.iter().all(|o| crate::after::landed(store, &mut repos, o)))
        .cloned()
        .collect()
}

/// One tick's pass: act on each [`due`] row.
pub fn tick(store: &Store, seats: &dyn Seats) -> Vec<Act> {
    let mut out = Vec::new();
    for t in due(store) {
        let project = t.project.clone().unwrap_or_default();
        let auto = store.project(&project).is_some_and(|p| p.auto_start.trim().eq_ignore_ascii_case("on"));
        // Written first, under the lock and re-read, so a second tick (or a
        // second process) finds the record and acts on the row once.
        let said = store.locked(|| {
            let mut row = store.find_task(&t.id)?;
            if row.status() != Status::Todo || row.section("Log").unwrap_or_default().lines().any(|l| l.contains(CLEARED)) {
                return None;
            }
            let on = row.after.join(", ");
            let line = match auto {
                true => format!("{CLEARED} ({on} landed) — started by the run: {project} allows auto_start"),
                false => format!("{CLEARED} ({on} landed) — {project}'s governor is told: start it or put it on a list"),
            };
            crate::log::note(store, &mut row, &line).ok()?;
            Some(line)
        });
        let Some(line) = said else { continue };
        store.git_commit(&format!("wsp: {} waits cleared", t.id));
        crate::store::log_line(store, &format!("{}: {}", t.id, line.trim_start_matches("wsp: ")));
        if auto {
            let policy = Policy { kind: crate::agent_kind::kind_or_default(""), model: None, effort: None };
            match crate::cycle::start_loose(store, &t.id, &policy) {
                None => out.push(Act::Started(t.id.clone())),
                Some(why) => {
                    crate::store::log_line(store, &format!("FAILED spawn {}: {why}", t.id));
                    // Not started: the governor is told instead, so it is not lost.
                    tell(store, seats, &t, Some(&why));
                    out.push(Act::Told(t.id.clone()));
                }
            }
        } else {
            tell(store, seats, &t, None);
            out.push(Act::Told(t.id.clone()));
        }
    }
    out
}

fn tell(store: &Store, seats: &dyn Seats, t: &Task, failed: Option<&str>) {
    let project = t.project.clone().unwrap_or_default();
    let why = failed.map(|w| format!(" (wsp tried to start it: {})", util::truncate(w, 160))).unwrap_or_default();
    let text = format!(
        "{}'s waits have cleared ({} landed): `{}` is a loose row at todo{why}. Start it (`wsp spawn {} --agent`) or put it on a list.",
        t.id,
        t.after.join(", "),
        util::truncate(&t.title, 60),
        t.id
    );
    let _ = seats.say(store, &project, &text, None);
}
