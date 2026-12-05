//! A governor seat with nothing left to govern is stood down. `wsp-337`.
//!
//! The compounding project's governor, cpd-2308, stayed seated with nothing
//! running under it: one more live `claude` holding its whole context while
//! the machine paged (`wsp-332`). Two seats, three rules.
//!
//! # A list's own seat: when its list is done
//!
//! [`crate::cycle::stand_down_own_seat`] already runs at the close, so a list
//! wsp runs leaves no seat behind it. This is the sweep behind that close, for
//! the list whose seat is filled again afterwards or was never reached: a done
//! list with somebody in its own post is stood down and ended once it is not
//! mid-turn. **Not while a rotation is in flight** — the successor is a live
//! agent on a slot that has not moved yet, and ending the post under it is the
//! reseat nobody asked for.
//!
//! # A list's own seat: through a long hold
//!
//! A held list starts nothing and wakes its governor for nothing: cpd-1 sat
//! 24 hours through one stop, 89 % of that list's governor memory
//! (`wsp-618`). So the seat of a held list wsp runs is ended when the hold's
//! `--until` is more than [`HELD_SECS`] away, or, with no `--until`, once it
//! has sat that long through the hold (`--on` and `--for` name no time). A
//! shorter `--until` keeps it, and so does one that has passed. Never on the
//! first tick that sees the hold, nor while something is owed in the seat's
//! spool, so what the hold itself says to the governor is read first. A list
//! run by hand is left alone: its governor is who types the `go`.
//!
//! **Vacated, not stood down, and marked [`AWAY`].** The reconciler seats a
//! successor when the list is running again (`go`), or, while still held, once
//! `--until` has passed ([`expired_holds`]). What is said to the post
//! meanwhile waits in its spool. A seat taken by hand during the same wait
//! gets [`HELD_SECS`] of its own.
//!
//! **Except a member's question** (`wsp-1026`): a member blocked on a `wsp ask`
//! or `wsp block` through a 24-hour hold would sit 24 hours. An open question
//! about a member of the list seats a successor at once ([`asked_while_away`]),
//! and a seat is not ended for the hold while one is open. A tell, a flag and
//! the run's own notices still wait for the pass or the expiry.
//!
//! # A project's seat: after a set idle time
//!
//! A project's seat outlives every run, so it is not ended with one. It is
//! ended when nothing has asked it anything for a while: no running or held
//! list with a member in the project (or under it), nothing in its
//! `wsp flag --seat` inbox, nothing owed it in its wake spool, and the agent
//! itself at a prompt. Any of those puts the clock back to zero; the clock is
//! `idle_since` on the governor record, so a daemon restart does not restart
//! it.
//!
//! **Vacated, and not marked stood down.** `stood_down` is a person's decision
//! that a post stays empty, and the reconciler honours it for ever. This is
//! the opposite: a new ask owes the scope an answer and the reconciler seats
//! it as it seats any vacant post with a backlog, and a list started by hand
//! under the project seats it as a running list's post. Nothing is lost by
//! ending it that a reseat does not bring back.
//!
//! **Never the primary interface**, which is the person's.
//!
//! The idle time is `idle_minutes` in `governor.json` under the state
//! directory, [`IDLE_MINUTES`] when absent. `0` turns the stand-down off.

use crate::cycle::Seats;
use crate::model::WorklistStatus;
use crate::place::State;
use crate::store::Store;
use crate::util;

/// How long a project's governor sits with nothing to do before it is ended.
pub const IDLE_MINUTES: u64 = 30;

/// The record's own key for when the seat was first found with nothing to do.
const IDLE_SINCE: &str = "idle_since";

/// The longest a hold keeps its list's governor seated.
pub const HELD_SECS: i64 = 60 * 60;

/// On a vacated record: wsp ended this seat for a hold, and owes the list a
/// successor when the hold is passed or expires.
pub const AWAY: &str = "away_for_hold";

/// Per held list, in the state directory: `since`, when the tick first saw it
/// held, and `ended_for`, the `--until` (or empty) a seat was last ended for.
/// Not on the governor record, which a reseat replaces whole.
const HELD_FILE: &str = "held-lists.json";

pub fn idle_minutes(state: &std::path::Path) -> u64 {
    std::fs::read_to_string(state.join("governor.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        .and_then(|v| v.get("idle_minutes").and_then(serde_json::Value::as_u64))
        .unwrap_or(IDLE_MINUTES)
}

pub fn tick(store: &Store, seats: &dyn Seats) {
    tick_at(store, seats, util::epoch_secs(), idle_minutes(&store.state));
}

fn tick_at(store: &Store, seats: &dyn Seats, now: i64, idle_minutes: u64) {
    stand_down_done_lists(store);
    end_held_seats(store, now);
    end_collecting_seats(store);
    if idle_minutes > 0 {
        stand_down_idle_projects(store, seats, now, idle_minutes as i64 * 60);
    }
}

/// Whether a rotation into this scope's seat is in flight: a successor named,
/// and the handover not failed.
fn rotating(store: &Store, scope: &str) -> bool {
    store.handovers().get(scope).is_some_and(|rec| {
        let said = |k: &str| rec.get(k).and_then(serde_json::Value::as_str).unwrap_or_default().to_string();
        !said("to").is_empty() && said("failed").is_empty()
    })
}

fn stand_down_done_lists(store: &Store) {
    let governors = store.governors();
    for w in store.worklists().iter().filter(|w| w.status() == WorklistStatus::Done) {
        if crate::governors::seat_of_scope(&w.id, &governors).is_some() && !rotating(store, &w.id) {
            crate::cycle::stand_down_own_seat(store, &w.id);
        }
    }
}

/// Whether a running or held list has a member in this project or under it.
fn list_under(store: &Store, index: &crate::resolve::Index, project: &str) -> bool {
    store
        .worklists()
        .iter()
        .filter(|w| matches!(w.status(), WorklistStatus::Running | WorklistStatus::Held))
        .flat_map(|w| w.groups().into_iter().flat_map(|g| g.members))
        .filter_map(|m| store.find_task(&m).and_then(|t| t.project))
        .any(|p| p == project || index.ancestors(&p).iter().any(|a| a == project))
}

/// Whether a hand raised and still open is this seat's to answer.
fn flag_open(store: &Store, scope: &str) -> bool {
    crate::message::raised(store)
        .iter()
        .filter(|m| !m.is_reply())
        .filter_map(|m| m.about.task().and_then(|id| store.find_task(id)))
        .any(|t| Seats::answering_scope(crate::cycle::seats(), store, &t).is_some_and(|s| s == scope))
}

fn end_held_seats(store: &Store, now: i64) {
    let path = store.state.join(HELD_FILE);
    let before: serde_json::Map<String, serde_json::Value> =
        std::fs::read_to_string(&path).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
    let mut after = serde_json::Map::new();
    for w in store.worklists().iter().filter(|w| w.status() == WorklistStatus::Held && w.runs_itself()) {
        let mut hold = before.get(&w.id).cloned().unwrap_or_else(|| serde_json::json!({ "since": now }));
        let since = hold["since"].as_i64().unwrap_or(now);
        let wait = w.held_until.clone().unwrap_or_default();
        let until = Some(util::epoch_of(&wait)).filter(|u| *u > 0);
        let seat = crate::governors::seat_of_scope(&w.id, &store.governors());
        let over = seat.as_ref().is_some_and(|seat| match until {
            Some(u) if u <= now => false,
            Some(u) if hold["ended_for"].as_str() != Some(wait.as_str()) => u - now > HELD_SECS,
            _ => now - since.max(util::epoch_of(&seat.since)) >= HELD_SECS,
        });
        let ready = since < now
            && !rotating(store, &w.id)
            && Seats::owed_to(crate::cycle::seats(), store, &w.id) == 0
            && !member_asks(store, w);
        if let Some(seat) = seat.filter(|_| over && ready) {
            end_for_hold(store, &w.id, &seat);
            hold["ended_for"] = serde_json::json!(wait);
        }
        after.insert(w.id.clone(), hold);
    }
    if after != before {
        let _ = std::fs::create_dir_all(&store.state);
        let _ = std::fs::write(&path, serde_json::Value::Object(after).to_string());
    }
}

/// A running list standing only on collecting measures keeps no governor
/// (`wsp-778`): the seat is vacated and marked [`AWAY`], as a long hold's is,
/// and the reconciler seats a successor once the measure is met
/// ([`crate::repair`] reads the same [`crate::measuring::standing_on`]).
fn end_collecting_seats(store: &Store) {
    for w in store.worklists().iter().filter(|w| w.status().is_running() && w.runs_itself()) {
        let Some(seat) = crate::governors::seat_of_scope(&w.id, &store.governors()) else { continue };
        if rotating(store, &w.id)
            || Seats::owed_to(crate::cycle::seats(), store, &w.id) != 0
            || member_asks(store, w)
            || !crate::measuring::standing_on(store, w)
        {
            continue;
        }
        let sitting = crate::cycle::occupied(store, &seat);
        crate::governors::vacate(store, &w.id);
        store.edit_governor(&w.id, |rec| {
            rec.as_object_mut().map(|o| o.insert(AWAY.into(), serde_json::json!(util::now_iso()))).is_some()
        });
        let said = |tail: &str| {
            crate::store::log_line(store, &format!("{} stands on a measure that is collecting — vacated its seat{tail}", w.id))
        };
        match sitting {
            None => said("; nobody was sitting in it"),
            Some(pane) => match crate::cycle::end_seat_when_idle(store, &pane) {
                Ok(()) => said(&format!("; {pane} is ended once it is not mid-turn, and a successor is seated when the measure is met")),
                Err(why) => said(&format!(", but could not arrange {pane}'s ending: {why}. `wsp despawn --pane {pane} --keep-tree` ends it")),
            },
        }
    }
}

fn end_for_hold(store: &Store, list: &str, seat: &crate::governors::Seat) {
    // Read before the vacate, which empties the record the room is found by.
    let sitting = crate::cycle::occupied(store, seat);
    crate::governors::vacate(store, list);
    store.edit_governor(list, |rec| {
        rec.as_object_mut().map(|o| o.insert(AWAY.into(), serde_json::json!(util::now_iso()))).is_some()
    });
    let said = |tail: &str| {
        crate::store::log_line(store, &format!("{list} is held for more than an hour — vacated its seat{tail}"))
    };
    let Some(pane) = sitting else { return said("; nobody was sitting in it") };
    match crate::cycle::end_seat_when_idle(store, &pane) {
        Ok(()) => said(&format!(
            "; {pane} is ended once it is not mid-turn, and a successor is seated when the hold is passed or expires"
        )),
        Err(why) => said(&format!(", but could not arrange {pane}'s ending: {why}. `wsp despawn --pane {pane} --keep-tree` ends it")),
    }
}

/// The held lists whose seat was ended for the hold and whose `--until` has
/// passed: each is owed its successor now.
pub fn expired_holds(store: &Store, now: i64) -> Vec<String> {
    let expired = |scope: &str| {
        store.worklist(scope).is_some_and(|w| {
            let until = w.held_until.as_deref().map(util::epoch_of).unwrap_or(0);
            w.status() == WorklistStatus::Held && until > 0 && until <= now
        })
    };
    store.governors().iter().filter(|(s, r)| r.get(AWAY).is_some() && expired(s)).map(|(s, _)| s.clone()).collect()
}

/// The held lists whose seat was ended for the hold and which a member's open
/// question waits on: each is owed its successor now, hold or no hold.
pub fn asked_while_away(store: &Store) -> Vec<String> {
    let governors = store.governors();
    store
        .worklists()
        .iter()
        .filter(|w| w.status() == WorklistStatus::Held && governors.get(&w.id).is_some_and(|r| r.get(AWAY).is_some()))
        .filter(|w| member_asks(store, w))
        .map(|w| w.id.clone())
        .collect()
}

/// Whether a member of this list has a question open that its governor owes an
/// answer: one wanting answering, not a reply, and not the person's own.
fn member_asks(store: &Store, w: &crate::model::Worklist) -> bool {
    let members: Vec<String> = w.groups().into_iter().flat_map(|g| g.members).collect();
    crate::message::raised(store)
        .iter()
        .filter(|m| m.wants_answering() && !m.is_reply() && !m.for_person)
        .filter_map(|m| m.about.task())
        .any(|id| members.iter().any(|m| m == id))
}

fn stand_down_idle_projects(store: &Store, seats: &dyn Seats, now: i64, idle_secs: i64) {
    let projects = store.projects();
    let index = crate::resolve::Index::new(projects.clone());
    let governors = store.governors();
    for (scope, rec) in governors.iter() {
        if crate::governors::is_primary(scope) || !projects.iter().any(|p| &p.id == scope) {
            continue;
        }
        let Some(seat) = crate::governors::seat_of_scope(scope, &governors) else { continue };
        // A seat that cannot be read is held, as everywhere: only an agent at
        // a prompt is idle.
        let at_a_prompt = seats.state(&seat.pane) == Some(State::Idle);
        let busy = !at_a_prompt
            || rotating(store, scope)
            || list_under(store, &index, scope)
            || Seats::owed_to(crate::cycle::seats(), store, scope) > 0
            || flag_open(store, scope);
        let since = util::epoch_of(rec.get(IDLE_SINCE).and_then(serde_json::Value::as_str).unwrap_or_default());
        if busy {
            if since > 0 {
                store.edit_governor(scope, |r| r.as_object_mut().is_some_and(|o| o.remove(IDLE_SINCE).is_some()));
            }
            continue;
        }
        if since <= 0 {
            store.edit_governor(scope, |r| {
                r.as_object_mut().map(|o| o.insert(IDLE_SINCE.into(), serde_json::json!(util::iso_at(now)))).is_some()
            });
            continue;
        }
        if now - since >= idle_secs {
            stand_down_project(store, scope, idle_secs / 60);
        }
    }
}

fn stand_down_project(store: &Store, scope: &str, minutes: i64) {
    let Some(seat) = crate::governors::seat_of_scope(scope, &store.governors()) else { return };
    // Read before the vacate, which empties the record the room is found by.
    let sitting = crate::cycle::occupied(store, &seat);
    crate::governors::vacate(store, scope);
    let said = |tail: &str| {
        crate::store::log_line(store, &format!("{scope}: nothing under its seat for {minutes} minutes — stood its seat down{tail}"))
    };
    let Some(pane) = sitting else { return said("; nobody was sitting in it") };
    match crate::cycle::end_seat_when_idle(store, &pane) {
        Ok(()) => said(&format!("; {pane} is ended once it is not mid-turn, and a new ask or list seats one again")),
        Err(why) => said(&format!(", but could not arrange {pane}'s ending: {why}. `wsp despawn --pane {pane} --keep-tree` ends it")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cycle::tests::ENDED;
    use crate::model::{Group, Status, Task, Worklist};
    use std::collections::BTreeMap;

    struct At(BTreeMap<String, State>);

    impl Seats for At {
        fn state(&self, seat: &str) -> Option<State> {
            self.0.get(seat).copied()
        }
    }

    fn idle() -> At {
        At(BTreeMap::from([("cpd-1".to_string(), State::Idle)]))
    }

    const MIN: i64 = 60;
    const T0: i64 = 1_800_000_000;

    fn world(tag: &str) -> (util::Isolated, Store) {
        let env = util::isolated(&format!("stand-down-{tag}"));
        let store = Store::at(env.home(), env.state());
        store.ensure_dirs().unwrap();
        store.save_project(&crate::model::Project::new("p")).unwrap();
        store.set_governor(
            "p",
            serde_json::json!({ "workspace": "cpd-1", "pane": "cpd-1", "host": util::hostname(), "kind": "claude" }),
        );
        ENDED.with(|e| e.borrow_mut().clear());
        (env, store)
    }

    fn ended() -> Vec<String> {
        ENDED.with(|e| e.borrow_mut().drain(..).collect())
    }

    fn seated(store: &Store, scope: &str) -> bool {
        crate::governors::seat_of_scope(scope, &store.governors()).is_some()
    }

    fn a_list(store: &Store, id: &str, status: WorklistStatus, member: &str) {
        let mut m = Task::new(member, member);
        m.project = Some("p".into());
        m.set_status(Status::Doing);
        store.save_task(&m).unwrap();
        let mut w = Worklist::new(id, id);
        w.set_status(status);
        w.set_groups(&[Group { members: vec![member.into()], agent: "claude".into(), ..Group::default() }]);
        store.save_worklist(&w).unwrap();
    }

    #[test]
    fn a_project_governor_with_nothing_under_it_ends_after_the_idle_time_and_not_before() {
        let (_env, store) = world("idle");
        tick_at(&store, &idle(), T0, 30);
        assert!(store.governors()["p"].get(IDLE_SINCE).is_some(), "the clock starts at the first idle reading");
        tick_at(&store, &idle(), T0 + 29 * MIN, 30);
        assert!(seated(&store, "p") && ended().is_empty(), "not before");
        tick_at(&store, &idle(), T0 + 30 * MIN, 30);
        assert_eq!(ended(), vec!["cpd-1".to_string()]);
        assert!(!seated(&store, "p"), "vacated");
        assert!(crate::governors::stood_at(&store.governors(), "p").is_none(), "not a person's decision: a new ask seats it");
        tick_at(&store, &idle(), T0 + 31 * MIN, 30);
        assert!(ended().is_empty(), "once");
    }

    #[test]
    fn a_running_or_held_list_with_a_member_in_the_project_keeps_the_seat_and_resets_the_clock() {
        for status in [WorklistStatus::Running, WorklistStatus::Held] {
            let (_env, store) = world(status.as_str());
            tick_at(&store, &idle(), T0, 30);
            a_list(&store, "run", status, "m-1");
            tick_at(&store, &idle(), T0 + 40 * MIN, 30);
            assert!(seated(&store, "p") && ended().is_empty(), "{status:?}");
            assert!(store.governors()["p"].get(IDLE_SINCE).is_none(), "the clock is back to zero");
        }
    }

    #[test]
    fn a_done_list_does_not_keep_the_seat() {
        let (_env, store) = world("done-under");
        a_list(&store, "run", WorklistStatus::Done, "m-1");
        tick_at(&store, &idle(), T0, 30);
        tick_at(&store, &idle(), T0 + 30 * MIN, 30);
        assert_eq!(ended(), vec!["cpd-1".to_string()]);
    }

    #[test]
    fn a_seat_mid_turn_or_unreadable_is_not_idle() {
        let (_env, store) = world("turn");
        let working = At(BTreeMap::from([("cpd-1".to_string(), State::Working)]));
        tick_at(&store, &working, T0, 30);
        tick_at(&store, &working, T0 + 60 * MIN, 30);
        let blind = At(BTreeMap::new());
        tick_at(&store, &blind, T0 + 60 * MIN, 30);
        tick_at(&store, &blind, T0 + 120 * MIN, 30);
        assert!(seated(&store, "p") && ended().is_empty());
    }

    #[test]
    fn a_hand_raised_to_the_seat_keeps_it_until_it_is_lowered() {
        let (_env, store) = world("flag");
        let mut m = Task::new("m-1", "m-1");
        m.project = Some("p".into());
        m.set_status(Status::Doing);
        store.save_task(&m).unwrap();
        let q = crate::message::Message::question(
            crate::message::Party::pane("cpd-9", ""),
            crate::message::Kind::Note,
            "which of the two?",
            crate::message::Waiting::new("cpd-9", "m-1"),
        )
        .about(crate::message::About::Task("m-1".into()));
        store.save_message(&q).unwrap();
        crate::cycle::install_tests::ANSWERS.with(|a| *a.borrow_mut() = Some("p".into()));
        assert!(flag_open(&store, "p"), "the fixture is an open hand the seat answers for");
        tick_at(&store, &idle(), T0, 30);
        tick_at(&store, &idle(), T0 + 90 * MIN, 30);
        assert!(seated(&store, "p") && ended().is_empty(), "it stays with a hand open");
    }

    #[test]
    fn something_owed_in_its_spool_keeps_the_seat() {
        let (_env, store) = world("owed");
        crate::cycle::install_tests::OWED.with(|o| o.borrow_mut().insert("p".into(), 1));
        tick_at(&store, &idle(), T0, 30);
        tick_at(&store, &idle(), T0 + 90 * MIN, 30);
        assert!(seated(&store, "p") && ended().is_empty());
    }

    #[test]
    fn the_primary_and_a_zero_idle_time_are_never_stood_down() {
        let (_env, store) = world("primary");
        store.set_governor(
            crate::governors::PRIMARY,
            serde_json::json!({ "workspace": "cpd-1", "pane": "cpd-1", "host": util::hostname() }),
        );
        store.save_project(&crate::model::Project::new(crate::governors::PRIMARY)).unwrap();
        tick_at(&store, &idle(), T0, 30);
        tick_at(&store, &idle(), T0 + 90 * MIN, 30);
        assert!(seated(&store, crate::governors::PRIMARY), "the person's seat stays");
        ended();
        tick_at(&store, &idle(), T0 + 200 * MIN, 0);
        assert!(ended().is_empty(), "0 is off");
    }

    #[test]
    fn a_done_lists_seat_is_stood_down_and_not_under_a_rotation() {
        let (_env, store) = world("done-list");
        a_list(&store, "run", WorklistStatus::Done, "m-1");
        store.set_governor(
            "run",
            serde_json::json!({ "workspace": "cpd-7", "pane": "cpd-7", "host": util::hostname(), "kind": "claude" }),
        );
        store.set_handover("run", serde_json::json!({ "from": "cpd-7", "to": "cpd-8" }));
        tick_at(&store, &idle(), T0, 0);
        assert!(seated(&store, "run") && ended().is_empty(), "a rotation in flight is left");

        store.clear_handover("run");
        tick_at(&store, &idle(), T0, 0);
        assert_eq!(ended(), vec!["cpd-7".to_string()]);
        assert!(!seated(&store, "run"));
        assert!(crate::governors::stood_at(&store.governors(), "run").is_some(), "stood down, so the reconciler does not refill it");
        tick_at(&store, &idle(), T0, 0);
        assert!(ended().is_empty(), "once");
    }

    /// wsp-778: a running list standing only on a collecting measure keeps no
    /// governor; one whose measure is met does.
    #[test]
    fn a_running_list_standing_on_a_collecting_measure_gives_up_its_seat_until_it_is_met() {
        use wsp_store::measure as m;
        let (_env, store) = world("collecting");
        a_list(&store, "run", WorklistStatus::Running, "m-1");
        let mut t = store.find_task("m-1").unwrap();
        t.set_status(Status::Todo);
        store.save_task(&t).unwrap();
        store.set_governor(
            "run",
            serde_json::json!({ "workspace": "cpd-2", "pane": "cpd-2", "host": util::hostname(), "kind": "claude" }),
        );
        let v = serde_json::json!({"name": "mm", "for": "1h", "reader": "m-1", "from": "m-1",
            "metrics": [{"name": "c", "source": "cycle", "contains": "x"}]});
        m::save(&m::dir_of(&store.root), &m::Measure::from_json(&v, 0).unwrap(), &v["metrics"]).unwrap();
        tick_at(&store, &idle(), T0, 0);
        assert!(!seated(&store, "run"), "vacated while the measure collects");
        assert!(store.governors()["run"].get(AWAY).is_some(), "marked away, so the successor is a reseat");
        assert!(crate::stand_down::expired_holds(&store, T0).is_empty());
    }

    #[test]
    fn a_running_lists_seat_is_left_alone() {
        let (_env, store) = world("running-list");
        a_list(&store, "run", WorklistStatus::Running, "m-1");
        store.set_governor(
            "run",
            serde_json::json!({ "workspace": "cpd-7", "pane": "cpd-7", "host": util::hostname(), "kind": "claude" }),
        );
        tick_at(&store, &idle(), T0, 0);
        assert!(seated(&store, "run") && ended().is_empty());
    }

    /// A list wsp runs, held with `until` (seconds from `T0`), its own seat
    /// filled by `cpd-2`.
    fn held(store: &Store, until: Option<i64>) {
        a_list(store, "run", WorklistStatus::Held, "m-1");
        let mut w = store.worklist("run").unwrap();
        w.held_until = until.map(|s| util::iso_at(T0 + s));
        store.save_worklist(&w).unwrap();
        sit(store, "cpd-2", T0 - 60 * MIN);
    }

    fn sit(store: &Store, pane: &str, since: i64) {
        store.set_governor(
            "run",
            serde_json::json!({ "workspace": pane, "pane": pane, "host": util::hostname(), "since": util::iso_at(since) }),
        );
    }

    fn at(store: &Store, secs: i64) {
        tick_at(store, &idle(), T0 + secs, 0);
    }

    #[test]
    fn a_hold_until_more_than_an_hour_ahead_ends_the_seat_and_its_expiry_owes_a_successor() {
        let (_env, store) = world("held-long");
        held(&store, Some(24 * 60 * MIN));
        at(&store, 0);
        assert!(ended().is_empty(), "not on the tick that first sees the hold");
        at(&store, MIN);
        assert_eq!(ended(), vec!["cpd-2".to_string()]);
        assert!(!seated(&store, "run"), "vacated");
        assert!(crate::governors::stood_at(&store.governors(), "run").is_none(), "not stood down");
        assert!(expired_holds(&store, T0 + 23 * 60 * MIN).is_empty(), "nobody before the hold expires");
        assert_eq!(expired_holds(&store, T0 + 24 * 60 * MIN), vec!["run".to_string()]);
        sit(&store, "cpd-3", T0 + 24 * 60 * MIN);
        at(&store, 30 * 60 * MIN);
        assert!(ended().is_empty() && seated(&store, "run"), "the successor of an expired hold stays");
        assert!(expired_holds(&store, T0 + 30 * 60 * MIN).is_empty(), "owed once");
    }

    /// `wsp-1026`: the seat a member's question reseated is not ended again
    /// for the hold while the question is open, so it does not churn hourly.
    #[test]
    fn a_seat_a_member_waits_on_is_kept_through_a_long_hold_and_ended_once_answered() {
        let (_env, store) = world("held-asked");
        held(&store, Some(24 * 60 * MIN));
        let q = crate::message::Message::question(
            crate::message::Party::pane("cpd-9", ""),
            crate::message::Kind::Note,
            "which of the two?",
            crate::message::Waiting::new("cpd-9", "m-1"),
        )
        .about(crate::message::About::Task("m-1".into()));
        store.save_message(&q).unwrap();
        at(&store, 0);
        at(&store, 2 * 60 * MIN);
        assert!(ended().is_empty() && seated(&store, "run"), "kept while a member waits on it");
        let mut answered = q.clone();
        answered.state_raw = "answered".into();
        store.save_message(&answered).unwrap();
        at(&store, 3 * 60 * MIN);
        assert_eq!(ended(), vec!["cpd-2".to_string()]);
    }

    #[test]
    fn a_short_hold_keeps_the_seat() {
        let (_env, store) = world("held-short");
        held(&store, Some(50 * MIN));
        for t in [0, MIN, 49 * MIN, 3 * 60 * MIN] {
            at(&store, t);
        }
        assert!(ended().is_empty() && seated(&store, "run"));
    }

    #[test]
    fn a_hold_with_no_end_ends_the_seat_after_an_hour_and_not_before() {
        let (_env, store) = world("held-open");
        held(&store, None);
        at(&store, 0);
        at(&store, 59 * MIN);
        assert!(ended().is_empty() && seated(&store, "run"), "not before");
        at(&store, 60 * MIN);
        assert_eq!(ended(), vec!["cpd-2".to_string()]);
        assert!(expired_holds(&store, T0 + 900 * 60 * MIN).is_empty(), "no end, so only a pass seats one");
        // Taken by hand during the same hold: an hour of its own.
        sit(&store, "cpd-3", T0 + 120 * MIN);
        at(&store, 179 * MIN);
        assert!(ended().is_empty());
        at(&store, 180 * MIN);
        assert_eq!(ended(), vec!["cpd-3".to_string()]);
    }

    #[test]
    fn a_seat_owed_something_is_kept_until_it_has_read_it() {
        let (_env, store) = world("held-owed");
        held(&store, Some(24 * 60 * MIN));
        crate::cycle::install_tests::OWED.with(|o| o.borrow_mut().insert("run".into(), 1));
        at(&store, 0);
        at(&store, MIN);
        assert!(ended().is_empty());
        crate::cycle::install_tests::OWED.with(|o| o.borrow_mut().clear());
        at(&store, 2 * MIN);
        assert_eq!(ended(), vec!["cpd-2".to_string()]);
    }
}
