//! What the daemon's tick repairs when no verb announced it. `wsp-147`.
//!
//! [`crate::cycle`] moves a run only on a verb, because every event it waits on
//! *is* a verb somebody ran: a member's `review` and `land`, a verifier's
//! `review` or `block`, the barrier agent's `go` or `hold`. Ed, 2026-10-04:
//! **wsp owns the state machine.** So the daemon runs [`crate::cycle::step`] for
//! every running list on every tick as well, and this module is the other half
//! of that — the states a verb never reaches, because nothing in them ever
//! wrote one.
//!
//! # The four, and the record each is keyed on
//!
//! Every run step is keyed on a record written *before* the spawn, inside the
//! store lock, so two passes racing find the record and start nothing twice.
//! These are the same shape, and it is the whole design:
//!
//! | state | how it is recognised | the record it keys on |
//! |---|---|---|
//! | the agent is gone | the seat reads [`State::Gone`], or `Idle` with the row still `doing` — at its `Stop` (told at once, `wsp-616`) or past [`STALLED_AFTER`] where no hook says | a marker line in the member's `## Log` |
//! | the start never claimed | `doing`, unclaimed, wsp's own start its last word | the `started by wsp:` line `cycle` already takes on |
//! | the landing was never recorded | settled, branch level with the trunk, no landing on the row | a landing line, which `wsp land` now writes too |
//! | `advance` skipped a member | settled, and nothing was started for it | a marker holding the reason, so it is said once per reason (`wsp-338`) |
//!
//! **A log line and not a state file, and that is the load-bearing choice.** A
//! separate `reconciled.json` would have to be kept in step with the task files
//! by every verb that can move either — `wsp mv`, `release`, a `despawn` — and
//! the day one of them forgot is the day the reconciler respawns an agent that
//! is working. The task's own `## Log` already survives all of those, and
//! reading it back costs nothing.
//!
//! # Two places, never one
//!
//! `cycle.log`, which is how a governor reads what the run has been doing, and
//! the seat, through [`crate::cycle::tell`]. **A repair that logged without
//! telling would be invisible for the hour between a governor's polls, and one
//! that told without logging would leave `cycle.log` — the file the next agent
//! reads to find out what happened — lying by omission.** `wsp-142` is what the
//! second failure costs: the member went to `review`, `advance` ran, started
//! nothing and wrote nothing, `worklist next` read `somewhere it did not
//! record`, and the governor went looking for the cause in the wrong record.
//!
//! # What it does not do
//!
//! It decides nothing. It does not pass a barrier, read a verdict, or judge
//! work — a barrier agent does that, and this only makes sure one exists. It
//! leaves a group its list runs by hand alone throughout: a governor reading
//! its own reviews by eye is not a wedged run, and a tick that respawned its
//! members would be a second governor nobody asked for.
//!
//! # The fifth, which is a seat rather than a member
//!
//! [`seat_kept`] is the one repair here that is not about a group's position, and
//! it is in this module because everything that makes it safe is here: the
//! [`Seats`] port, the [`EVERY`] clock, and the record-first discipline at the
//! top of the file. It fills a governor seat that reads `Empty`/`Gone` for
//! [`EMPTY_TICKS`] passes on a list that is running, and it seats one for a list
//! that has none — "governors are wsp's to allocate, not an agent's to remember".
//!
//! **It says it in one place rather than two, and that is the exception.** The
//! rule above is that a repair which logged without telling would be invisible
//! for the hour between a governor's polls. Here there is no governor to tell:
//! the whole finding is that nobody is in the seat. The second place is the
//! successor's own work order — [`crate::cmd_spawn::unheld`] names the seat, why
//! it was empty and how much was held for it — which is the moment somebody can
//! read it, and reading it twice is the cost `skipped` argues about.

use crate::model::{Status, Task, Worklist, WorklistStatus};
use crate::cycle::Seats;
use crate::place::State;
use crate::cmd_checkout::Flow;
use crate::store::Store;
use crate::util;
use crate::worklist::{self, Position, Reading};

/// How long an agent may sit at a prompt with its row still at `doing` before
/// the row stops being taken at face value.
///
/// Ten minutes. (`cycle`'s `WEDGED_AFTER`, for a start that never claimed, is
/// a minute since wsp-469; this is a seat that claimed and then went quiet.) An
/// agent that has *stopped* is not slow, and nothing downstream notices — its row
/// says `doing` and its claim says held, so every reading of the run agrees it
/// is going.
const STALLED_AFTER: i64 = 10 * 60;

/// The marker in a member's `## Log` saying the run has noticed its agent is
/// not working on it.
///
/// **Read back by prefix, and written at most once per member per stall.** The
/// repair has to tell three states apart — never noticed, noticed and told,
/// and past the point of telling again — and only a record that survives a
/// daemon restart can. It is written under the store lock and re-read inside
/// the same lock that decides whether to write it, so two ticks racing cannot
/// both tell.
pub const NOTICED: &str = "wsp: this member's seat reads";

/// The marker in a member's `## Log` saying its seat is waiting on somebody,
/// and on whom — [`crate::waiting`]'s sentence after it.
///
/// Written through [`told_once`], so a seat waiting all night is said once and
/// not once a minute, and a seat that moves from a prompt to an open question
/// is said again because the sentence changed. It also clears [`NOTICED`]: a
/// seat that was waiting was not stalled, so whatever it was told before the
/// wait is not a reason to end it after.
const WAITING: &str = "wsp: held while waiting —";

/// The marker in a member's `## Log` saying its work is on the trunk, and the
/// commit it is on.
///
/// Written by [`crate::cmd_checkout::land`] and by [`unrecorded_landing`], and
/// read by both to answer "has this member's work changed since?". Its being
/// the key for the re-verify is the whole of `wsp-136` item 1: `updated` moves
/// on any write at all, so a governor's `wsp note` used to buy a fresh verifier
/// on code nobody had touched.
pub use crate::log::LANDED;

/// The marker in a member's `## Log` saying its work is finished and waits for a
/// verifier, and the commit it is finished at: `wsp: ready <sha> on <branch>`.
///
/// Written by `wsp review` (and the last leg's `wsp leg done`) when the member's
/// tree is clean and its branch is ahead of the trunk. **It is not a landing**:
/// [`landed`] does not read it, so ending, `after`, the barrier and
/// `build_output` never take a ready row for work that is on the trunk. The
/// verifier lands it, on a hold. Only a member of a group wsp runs a verifier
/// for gets the new flow; a row in no such run is landed by its own agent's
/// `wsp land`, as before.
pub const READY: &str = "wsp: ready";

/// Written by `wsp submit` when the member's tree has nothing ahead of the
/// trunk: the row's own account that it lands no commit (`wsp-777`).
pub(crate) const NOTHING_TO_LAND: &str = "submit: nothing to land";

/// The same marker on a **verifier's** row, naming the commit it was asked to
/// read. A different word and the same shape, and the shape is what matters:
/// [`landed`] reads both, because the question a reader is asking — "what is
/// this row's commit?" — has one answer whichever of the two rows carries it.
pub const READING: &str = "wsp: reading";

/// How long between passes. A minute, and the same interval as
/// [`crate::attention`]'s for a reason worth stating rather than inheriting:
/// every threshold this module compares against is minutes long, so a shorter
/// pass would re-read every seat in every running group several times per
/// threshold and change nothing, and a longer one would make the reconciler
/// slower than the thing it is repairing.
const EVERY: i64 = 60;

/// How many passes must read a governor seat `Empty` or `Gone` before wsp seats
/// a successor into it. Two, and the second one is the whole of the delay.
///
/// **Not zero, and one is the tempting number.** A seat reads `Empty` for a
/// moment every time its agent is cleared and restarted, and `Starting` covers
/// only the window where a backend says so — `place_compound` reads a pane with
/// a shell in it and no named agent as `Empty`, which is the ordinary state of a
/// pane between two agents. Seating on that reading gives a run two governors
/// for one question, which is `wsp-114`'s shape arrived at by a different road.
///
/// **Two ticks is two minutes and it is counted, not timed.** The count lives on
/// the governor record ([`crate::governors::Vacancy`]) rather than in
/// [`Pass`], because the daemon `exec`s itself when an install lands underneath
/// it — which is exactly when a person is most likely to be installing, mid-run,
/// with a governor dead.
pub const EMPTY_TICKS: u64 = 2;

/// The pass's own clock, held between ticks.
///
/// **Separate from [`crate::attention::Pass`], and not a second reading of the
/// same one.** That pass exists to notice changes in the store and is woken by
/// them; this one exists for conditions that raise no event and write no
/// record, which is precisely the case a wake-driven gate never fires on.
/// Sharing one gate would tie "somebody woke the daemon" to "a member's agent
/// exited", which is the defect `wsp-147` exists to remove.
pub struct Pass {
    last: Option<i64>,
}

impl Pass {
    pub fn new() -> Pass {
        Pass { last: None }
    }

    /// Whether it is time. `None` is due at once: a daemon started by hand is
    /// normally started because something is already wrong, and the states this
    /// repairs are exactly the ones nothing else will ever report.
    pub fn due(&self, at: i64) -> bool {
        self.last.is_none_or(|last| at - last >= EVERY)
    }
}


/// Whether the tick's last-barrier loop has anything to find in this list.
///
/// A list that is not done is always read: its position can move. A done list
/// cannot, so the one thing left in it is a barrier check still holding a claim
/// (`wsp-218`).
fn a_finished_checks_list_is_read(w: &Worklist, with_a_claim: &std::collections::BTreeSet<String>) -> bool {
    w.status() != WorklistStatus::Done || with_a_claim.contains(&w.id)
}

/// Every row run as legs whose record has run out with the last leg skipped,
/// finished (`wsp-360`): [`crate::leg_seat::finish_skipped_out`], for a record
/// that got there by hand. Idempotent — a finished row is at review.
pub fn finish_skipped_out(store: &Store) {
    for t in store.tasks_shared().iter().filter(|t| t.status() == Status::Doing && crate::legs::staged(t)) {
        if crate::legs::ended_in_a_skip(&crate::legs::legs(t)) {
            crate::leg_seat::finish_skipped_out(store, &t.id);
        }
    }
}

/// One tick: the run's own steps, then these repairs, for every running list.
///
/// Idempotent by the property at the top of the module, which is what lets this
/// run on a timer. A tick while the last one is still working finds the record
/// and starts nothing twice.
pub fn tick(store: &Store, seats: &dyn Seats, pass: &mut Pass) {
    pass.last = Some(util::epoch_secs());
    wsp_base::calls::phase("repair:frozen");
    say_frozen_screens(store, seats);
    // **Not about a running list at all**, and first for that reason: an answer
    // held for an asker that was mid-turn (`wsp-204`) is owed whatever any list
    // is doing, and an asker sitting idle on an answered question is the hand
    // relay `wsp-144` exists to remove. See [`crate::cmd_message::deliver_held`].
    wsp_base::calls::phase("repair:held");
    for line in crate::cmd_message::deliver_held(store, seats) {
        stamp(store, &line);
    }
    // And what is held for a post nobody will sit in again: a done list's
    // (`wsp-216`). Its own lines, through `cycle.log`.
    wsp_base::calls::phase("repair:done-lists-held");
    crate::cycle::hand_on_what_done_lists_held(store);
    wsp_base::calls::phase("cycle");
    // The branch tips are read once per repository for this loop (`wsp-769`).
    let reads = worklist::tick_reads();
    for w in store.worklists().into_iter().filter(|w| w.status().is_running()) {
        // **A landing nobody recorded is written down before the step**, so
        // the pass the step opens on that member reads the commit. After it,
        // the pass carried no `read`, a re-verify fell back to comparing
        // instants a second apart, and whether a member put back at review
        // bought a fresh verifier depended on the clock — the wsp-188 verifier
        // found it as a test that failed one run in three.
        let before = worklist::position(store, &w, Reading::Landed);
        if let Some(at) = before.at {
            // First, so a by-merge row's landing names the commit on the
            // remote's trunk and never what the local one stands at.
            crate::by_merge::land_merged(store, &w, at, &before);
            if w.groups().get(at - 1).is_some_and(|g| g.policy().is_some()) {
                unrecorded_landing(store, &w, at, &before);
            }
            landed_at_doing(store, &w, at, &before);
        }
        if !crate::cycle::step(store, &w, seats).is_empty() {
            worklist::refs_moved();
        }
        let pos = worklist::position(store, &w, Reading::Landed);
        let Some(at) = pos.at else { continue };
        let groups = w.groups();
        let Some(g) = groups.get(at - 1) else { continue };
        // Hand-run: its governor reads its own reviews and decides when to
        // spawn, so there is nothing here to repair. See the module docs.
        if g.policy().is_none() {
            continue;
        }
        gone_member(store, seats, &w, at, &pos);
        skipped(store, &w, at, &pos);
        parked_members(store, &w, at, &pos);
        landed_for_an_idle_seat(store, seats, &w, at, &pos);
    }
    drop(reads);
    // A reason a send-back could not type to its pane, typed once the seat reads idle.
    wsp_base::calls::phase("repair:tells");
    retry_undelivered_tells(store, seats);
    // And a leg whose seat has stopped without closing it (`wsp-372`): told
    // once, then closed from its baton or flagged to the person.
    wsp_base::calls::phase("closing");
    crate::closing::tick(store, seats);
    // A row whose legs ran out with the last one skipped, by a record written
    // by hand: no seat is left to type `wsp review` (`wsp-360`).
    finish_skipped_out(store);
    // **After** the loop, and for a different reason to every repair above: this
    // one is about a run that has *finished*, so there is no group at a
    // position to read it from. `wsp-136` item 3 — the last barrier's check was
    // the one agent `end_behind` could never reach, because ending it at the
    // pass is ending the turn in which it reviews its own row, and there is no
    // next pass to reach it from.
    //
    // **Running *and* held**, and the `held` half is here because the first
    // version of this loop filtered to running lists alone — so the predicate
    // below was widened and then never reached. Found by installing and looking
    // at `wsp wip` for twenty minutes afterwards: `wsp-process` is held, its
    // finished barrier check was still standing, and the reading that should
    // have found it was never asked about that list at all.
    //
    // **And done**, since `wsp-208`: a run wsp closes past its last barrier is
    // closed inside that barrier check's `go`, so the check is left standing
    // to review its row, and this is the only thing that reaches it after.
    //
    // **But a done list is only read while a check of its own still holds a
    // claim** (`wsp-218`). Every list that ever finished is `done` for good, and
    // reading one is `position` plus every task in the store, so the cost of this
    // loop was growing by a list per run, every tick, to find nothing. The
    // claims are read once for the whole loop.
    wsp_base::calls::phase("barrier");
    let mut claimed = None;
    for w in store.worklists().into_iter().filter(|w| {
        matches!(w.status(), WorklistStatus::Running | WorklistStatus::Held | WorklistStatus::Parked | WorklistStatus::Done)
    }) {
        let claimed = claimed.get_or_insert_with(|| crate::cycle::lists_with_a_barrier_claim(store));
        if !a_finished_checks_list_is_read(&w, claimed) {
            continue;
        }
        crate::cycle::end_all(store, crate::cycle::last_barrier_left_behind(store, &w));
    }
    // And every verifier whose verdict is recorded, whichever group it read.
    // `wsp-158` — a verifier's turn ends with its own verdict and it was then
    // left sitting in its seat holding a claim for the rest of the night.
    wsp_base::calls::phase("ending");
    let verdicts = crate::cycle::verdicts_recorded(store);
    if !verdicts.is_empty() {
        stamp(store, &format!(
            "{} recorded a verdict and {} nothing left to do — ending {}",
            verdicts.len(),
            if verdicts.len() == 1 { "has" } else { "have" },
            verdicts.join(" ")
        ));
    }
    let ended_verdicts = !verdicts.is_empty();
    crate::cycle::end_all(store, verdicts);
    // And every pass on a member whose verdict is in, or that a newer landing
    // superseded — `wsp-188`'s verifiers hold no claim, so the line above
    // never sees them. Each is ended once, with the outcome on the pass.
    let ended = crate::cycle::passes_finished(store, seats);
    let ended_passes_any = !ended.is_empty();
    if !ended.is_empty() {
        stamp(store, &format!("verifier seat(s) with nothing left to do, ended: {}", ended.join(" ")));
    }
    // And every leg that is done and still seated (wsp-293): the same, per leg,
    // with the outcome on its entry. Its tree goes with the sweep below.
    let mut ended_legs = crate::cycle::legs_finished(store, seats);
    // And a piece's, the same (`docs/pieces.md`, *The run*, "Ending").
    ended_legs.extend(crate::cycle::pieces_finished(store, seats));
    let ended_legs_any = !ended_legs.is_empty();
    if !ended_legs.is_empty() {
        stamp(store, &format!("leg or piece seat(s) with nothing left to do, ended: {}", ended_legs.join(" ")));
    }
    // And a row run as legs or pieces, by hand, whose next parts nobody
    // started: a launch that was lost, or a part held at the cap until a place
    // came free. For pieces, a batch owed its close and the row its review too.
    let mut owed = crate::cycle::legs_owed(store, seats);
    owed.extend(crate::cycle::pieces_owed(store, seats));
    if !owed.is_empty() {
        stamp(store, &format!("legs or pieces owed on rows no list runs, started: {}", owed.join(" ")));
    }
    // And a loose row whose `after` rows have all landed (`wsp-853`): started, or
    // its governor told, once.
    wsp_base::calls::phase("loose-waits");
    for act in crate::loose_waits::tick(store, seats) {
        match act {
            crate::loose_waits::Act::Started(id) => stamp(store, &format!("{id}: its waits have cleared — started")),
            crate::loose_waits::Act::Told(id) => stamp(store, &format!("{id}: its waits have cleared — its governor is told")),
        }
    }
    // And every barrier check whose verdict is in (`wsp-230`): it holds no
    // claim either, so the claim-keyed ending above never sees one.
    wsp_base::calls::phase("ending:checks");
    let mut ended = crate::cycle::checks_finished(store, seats);
    ended.extend(crate::cycle::checks_orphaned(store, seats));
    if !ended.is_empty() {
        stamp(store, &format!("barrier check seat(s) with nothing left to do, ended: {}", ended.join(" ")));
    }
    // **A seat that ended has freed a place under the seat's cap**, and the
    // step above ran before it did: a start the cap held back (`compounding-051`
    // at `wsp timeline compounding-048`, 10 minutes) waited for the next tick to
    // be tried again. So when any ending above ended a seat, the running lists
    // are stepped once more, now. `wsp-366`.
    if ended_verdicts || ended_passes_any || ended_legs_any || !ended.is_empty() {
        step_running(store, seats);
        let mut owed = crate::cycle::legs_owed(store, seats);
        owed.extend(crate::cycle::pieces_owed(store, seats));
        if !owed.is_empty() {
            stamp(store, &format!("legs or pieces owed on rows no list runs, started in the place a seat freed: {}", owed.join(" ")));
        }
    }
    // And their trees, read off the disk rather than off the endings above, so
    // a tree whose seat went some other way — or before this — goes too.
    // `wsp-289`, after compound's disk filled with 56 of them.
    wsp_base::calls::phase("sweep:check-trees");
    crate::check_tree::tidy(store, &ended);
    // And a finished leg's (wsp-297): the same read off the disk.
    crate::leg_tree::tidy(store, &[ended.clone(), ended_legs].concat());
    // And the build output of a landed row nobody is working in any more
    // (`wsp-327`): `wsp done` takes the tree, and rows wait at review for days.
    wsp_base::calls::phase("sweep:build-output");
    crate::build_output::tidy(store);
    // And the rows at review nothing is owed on, closed in one commit
    // (`wsp-547`), before the scratch sweep so a closed row's is read as closed.
    wsp_base::calls::phase("sweep:auto-close");
    crate::auto_close::tidy(store);
    // And whether the disk those trees are on is running out.
    // And the scratch of rows that have closed (`wsp-373`).
    wsp_base::calls::phase("sweep:scratch");
    crate::scratch::tidy(store);
    wsp_base::calls::phase("sweep:disk");
    crate::disk::tidy(store);
    // And the build holds of processes that died, and the load warning's edges
    // (`wsp-331`).
    // Under `WSP_HOST=manager`, over the beat's facts as folded (wsp-028).
    wsp_base::calls::phase("sweep:throttle");
    crate::throttle::tidy_given(store, crate::fold::facts(store).map(|f| throttle_given(&f)));
    // And a cold build for a tip that has none, while the person is away (`wsp-342`).
    wsp_base::calls::phase("sweep:cold");
    crate::cold::when_away(store, &crate::cycle::launch_out);
    // And every member whose verification holds — `wsp-193`, which has its own
    // never-end rules and its own once-only record. See [`crate::ending`].
    wsp_base::calls::phase("ending:verification");
    crate::ending::tick(store, seats);
    // And every claim whose seat the manager reports gone (`wsp-344`), after
    // the ending above, which sweeps a gone seat's tree off its binding.
    wsp_base::calls::phase("repair:gone-seat-claims");
    gone_seat_claims(store, seats);
    // And a governor seat with nothing left to govern (`wsp-337`).
    wsp_base::calls::phase("stand-down");
    crate::stand_down::tick(store, seats);
    // And a governor whose supervisor has refused every tell for [`crate::refusals::REFUSED_TICKS`]
    // ticks running (`wsp-634`): ended, so the pass below seats a successor.
    wsp_base::calls::phase("repair:refusing");
    refusal_tick(store, seats);
    // And a shell command waiting on itself (`wsp-397`).
    stuck_tick(store, seats);
    // **Collected first and then visited once each**, which is the whole of the
    // second trigger and the reason it is here rather than in the loop above.
    // A scope on a running list and a scope with a backlog are the same seat, and
    // running the loop above and this one over the same scope in the same pass
    // counted it twice and seated on the first tick — the two ticks `wsp-148`
    // asks for were spent by one pass. Found by running it, in a sandbox, and the
    // two log lines carried the same second on them.
    wsp_base::calls::phase("seats");
    for (scope, trigger) in seat_scopes(store) {
        seat_vacant(store, seats, &scope, &trigger);
    }
    // And the person's own agent seat, while it is owed (wsp-878).
    wsp_base::calls::phase("agent-seat");
    agent_seat_tick(store, seats);
    queue_unanswered_asks(store, crate::util::epoch_secs());
    report_agent_usage(store);
    // **Last, so the room it reads is the room this pass left**: every ending
    // above has freed its place, and a start taken before them would be
    // judged against seats that have already stopped. A list it starts is a
    // running list from the next tick's step and governor seating on. One
    // list a pass (`wsp-384`).
    wsp_base::calls::phase("pickup");
    crate::pickup::tick(store);
}

/// A beat's facts as the throttle reads them: the same reading `throttle run`
/// decides on under `WSP_JOBS=manager` ([`crate::throttle::Given::of_facts`],
/// wsp-052): the beat's `CPU_Speed_Limit`, else the top of its thermal state's
/// band. The holds the sweep reaps are judged by the manager's job table
/// there, not by `kill -0`.
pub fn throttle_given(f: &wsp_host_api::HostFacts) -> crate::throttle::Given {
    crate::throttle::Given::of_facts(f)
}

/// The step on every running list: what the tick does first, and again once an
/// ending has freed a place. Idempotent, so twice in a pass starts nothing twice.
fn step_running(store: &Store, seats: &dyn Seats) {
    for w in store.worklists().into_iter().filter(|w| w.status().is_running()) {
        let _ = crate::cycle::step(store, &w, seats);
    }
}

/// Every scope this pass will look at a seat for, each one once.
///
/// **Two sources and one list.** The first is a running list's own seat — see
/// [`seat_kept`], which is where the chain is walked. The second is a scope
/// that owes somebody an answer: a list that has finished, and a project that
/// was never a list, both hold their backlog for ever without it, because
/// nothing but a governor clears a spool and the only thing that put a governor
/// anywhere was the first source. `wsp watch --status` would go on reading
/// `unseated · 2 held · reseating` for exactly those scopes, which says a
/// governor is on its way and is a sentence about a governor nothing was sent to
/// seat.
///
/// **A scope with no governor record is not in the second list.** `wake` reads it
/// as `no seat on this scope`, which is true and is a person's decision —
/// somebody addressed a project that has no governor, and seating one for every
/// scope anybody has ever sent a message to is a different feature. What belongs
/// here is a post that exists and is empty, which is the same vacancy as a dead
/// governor either way.
///
/// **Ordered, and deduped as it is built** — a set in insertion order, so the
/// seat a running list governs is examined as that list's own and the backlog
/// contributes nothing new for it.
fn seat_scopes(store: &Store) -> Vec<(String, String)> {
    seat_scopes_owing(store, Seats::scopes_owed(crate::cycle::seats(), store))
}

/// [`seat_scopes`], with the backlog half asked only of the scopes in `owed`.
///
/// **One walk and two callers, and the narrower one is `wsp-320`.** [`will_seat`]
/// asks about one scope, and it used to ask by building the whole list — a
/// `scopes_owed` over every seat's spool — so the wake walk, which asks it once
/// per vacant seat, was quadratic in seats: on 43 of them it was most of the
/// daemon's CPU, every minute, at idle. Another scope's backlog can only add
/// that scope to the list, never take this one out of it, so asking only this
/// scope's backlog is the same answer for it.
fn seat_scopes_owing(store: &Store, owed: Vec<(String, usize)>) -> Vec<(String, String)> {
    let add = |scope: String, trigger: String, out: &mut Vec<(String, String)>| {
        // First one wins, so the seat a running list governs is reported as that
        // list's — the more specific of the two reasons.
        if !out.iter().any(|(s, _)| *s == scope) {
            out.push((scope, trigger));
        }
    };
    // **The lists' half is remembered** (`wsp-320`): it is the store alone, and
    // the wake walk asks it once per vacant seat, which was a `position` over
    // every running list each time for an answer that had not moved.
    let lists_half = store.remembered("repair::seat_scopes.lists", || {
        let mut out: Vec<(String, String)> = Vec::new();
        // **Running, and with a group still ahead of it.** `wsp-177`: a list whose
        // every barrier is passed has no next step for a seat to take, whatever its
        // status says for the moment before `done` is written. Read `Settled`,
        // which is the store alone: `will_seat` asks this from `wsp watch --status`
        // too, and a git process per member there would be paid on every read.
        let lists = store.worklists();
        for w in lists.iter().filter(|w| w.status().is_running()) {
            if worklist::position(store, w, Reading::Settled).finished() {
                continue;
            }
            add(
                crate::cycle::governing_post(store, w).unwrap_or_else(|| w.id.clone()),
                RUNNING.to_string(),
                &mut out,
            );
        }
        // **A parked list's post is not seated for what it owes either**, and this
        // is the half of `wsp-173` the status alone does not reach. A parked list
        // already contributes nothing above, because it is not running; but a seat
        // with a backlog is seated by the loop below whatever the list under it is
        // doing, so a person's pause would be undone by the first hand raised on a
        // member still in flight. Read as the list's post, so a project seat that
        // also governs a *running* list is already in `out` and keeps its reason.
        let mut paused: Vec<String> = lists
            .iter()
            .filter(|w| w.status() == WorklistStatus::Parked)
            .map(|w| crate::cycle::governing_post(store, w).unwrap_or_else(|| w.id.clone()))
            .collect();
        // **And a list's own post is not seated for what it owes unless the list is
        // running** (`wsp-177`). `tokenhub-spec-sync` was `done` at 10:27 on
        // 2026-10-05. At 15:11 it was reseated anyway, and the line said "this
        // list is running" because the backlog trigger reused that sentence. A
        // finished or unstarted list has no next step for a governor to take.
        // Held lines stay held, and `--status` says nobody is coming. Only the
        // list's own id, not its post: a project seat over a finished list still
        // answers for the project, which is the other half of this trigger.
        paused.extend(lists.iter().filter(|w| !w.status().is_running()).map(|w| w.id.clone()));
        (out, paused)
    });
    let (mut out, paused) = (lists_half.0.clone(), &lists_half.1);
    // A running list standing only on collecting measures (`wsp-778`) has no
    // next step for a governor: its post is not seated for it. Outside the
    // remembered half, because the ledger is a file and not the store; the post
    // is seated again once the measure is met and the row is startable.
    for w in store.worklists().iter().filter(|w| w.status().is_running() && crate::measuring::standing_on(store, w)) {
        out.retain(|(scope, why)| !(*scope == w.id && why == RUNNING));
    }
    // A held list is in neither half, so one whose seat was ended for the hold
    // is added here once the hold expires (`wsp-618`). Outside the remembered
    // half: the clock moves it, not the store.
    for scope in crate::stand_down::expired_holds(store, util::epoch_secs()) {
        add(scope, "its hold has expired".to_string(), &mut out);
    }
    // And at once, whatever the hold, for a member's open question (`wsp-1026`):
    // a member blocked on its governor does not sit out a 24-hour hold. A tell
    // or a flag to the post still waits for the pass or the expiry.
    for scope in crate::stand_down::asked_while_away(store) {
        add(scope, "a member's question waits on it".to_string(), &mut out);
    }
    let governors = store.governors();
    // **`scopes_owed`, which is `wsp-178`'s question** — held is not owed:
    // `wsp-166` withholds a governor's non-decisions from its seat, and a scope
    // whose whole spool is withheld owes nothing while `depth() > 0` says it is
    // holding something. `tokenhub-spec-sync` is the live case — three entries,
    // all `edge: left`, reseated every twenty minutes for hours.
    //
    // **Never the primary interface's** (`wsp-279`). It is filled on demand,
    // by the person's press of Chat or `wsp spawn --primary`: what is held for
    // it waits for the person, and a reconciler that seated it because a
    // `--tell` landed while it was empty would start an agent at 3am that
    // nobody talks to (README, *Does the daemon refill it unprompted?*).
    for (scope, owed) in owed {
        if governors.contains_key(&scope) && !paused.contains(&scope) && !crate::governors::is_primary(&scope) {
            // The count in the sentence is the count this walk counted, so the
            // line cannot claim a scope owes an answer without a number behind it.
            add(scope, format!("it owes {owed} and nothing is answering it"), &mut out);
        }
    }
    out
}

/// Whether the reconciler looks at this scope's seat at all — on a running list,
/// or owed something.
///
/// **The sentence asks this and not a copy of it**, which is the shape `wsp-148`
/// has been sent back for: `compound-parity`, vacated a month and holding eight
/// lines none of which is owed, read `unseated · 8 held · counting` on
/// 2026-10-06 while this walk never counted it.
pub fn will_seat(store: &Store, scope: &str) -> bool {
    let owed = Seats::owed_to(crate::cycle::seats(), store, scope);
    let owed = if owed > 0 { vec![(scope.to_string(), owed)] } else { Vec::new() };
    seat_scopes_owing(store, owed).iter().any(|(s, _)| s == scope)
}

/// **Why this pass is looking at this seat — two words, not a new field.** The
/// same sentence served both triggers, and `wsp-174` caught it on the trunk:
/// `tokenhub-spec-sync` is a `done` list and `cycle.log` said *this list is
/// running* on 149 lines about it. Its own note on this — "worth a word on the
/// third reader rather than a new field" — is the right call: a trigger belongs
/// in the sentence that reports it, and a second field on the governor record
/// would be one more thing for every writer that replaces the whole value to
/// remember.
/// **`RUNNING` is a constant and the other trigger is not**, because only one of
/// them can be asserted from what the walk knows. "This list is running" is a
/// fact about a worklist the walk has in hand. "It owes an answer" is a fact
/// about a count, and `wsp-178`'s third item is that the sentence must stop
/// claiming it for a scope that owes none — so the sentence carries the number
/// the count was read at, and there is no way to say it without one.
const RUNNING: &str = "this list is running";

/// One dated line in `cycle.log`, through the daemon's own file handle.
///
/// **The store is a parameter and not taken from here**, because this runs inside
/// the daemon where the store already exists, and because a repair's lines and
/// the run steps' have to land in the *same file*: the reconciler's stdout is
/// launchd's `daemon.log`, so "through stdout" would have put them in a file
/// nobody reads for a run. See [`crate::store::log_line`].
pub fn stamp(store: &Store, line: &str) {
    crate::store::log_line(store, line);
}

/// Every seat whose screen this pass overruled, said once each.
///
/// **Said here rather than inside the reading that overrules it.** [`crate::cmd_spawn::Fleet`] is
/// what turns a frozen opencode screen into `Idle`, and it is deliberately a
/// cheap function on a port that a panel calls four times a second — it has no
/// store, no file and no place to put a sentence. This has all three, and a
/// governor reading `cycle.log` after a seat has been frozen for an hour wants
/// to see it said for that hour rather than once, which is the difference
/// between this and a note in the seat's own record.
///
/// **A cross-check on the reading rather than a duplicate of it.** The decision
/// is `crate::overrule`, called once in both places; this re-asks the same
/// question so the *report* exists, and a disagreement between them would be a
/// bug worth seeing rather than a silent one.
fn say_frozen_screens(store: &Store, seats: &dyn Seats) {
    let compound = crate::place_compound::Compound::new();
    let tasks = store.tasks_shared();
    for t in tasks.iter() {
        if !matches!(t.status(), Status::Review | Status::Done) {
            continue;
        }
        for seat in store.panes_for_task(&t.id) {
            if seats.state(&seat) != Some(State::Working) {
                continue;
            }
            let session = compound.session_of(&crate::place::Seat::new(&seat));
            let Some(finished) = (!session.is_empty())
                .then(|| seats.opencode_finished_at(&session))
                .flatten()
            else {
                continue;
            };
            if crate::cycle::overrule(State::Working, Some(finished), util::epoch_secs()) != State::Working {
                stamp(
                    store,
                    &format!(
                        "{seat}: the screen says working and opencode finished this session at {finished} — read as idle"
                    ),
                );
            }
        }
    }
}

/// **A governor that refuses every tell is deaf** (`wsp-634`). The seat's
/// supervisor answered `failed` — `refused`, composer empty and the seat idle —
/// and the sentence was held and tried again, tick after tick, three times on
/// 2026-11-14 for hours, until a person ended the seat by hand. After
/// [`crate::refusals::REFUSED_TICKS`] in a row the daemon does that: the seat is
/// ended once it is not mid-turn, it reads `gone`, and [`seat_vacant`] seats a
/// successor on the next pass. The reason goes in `cycle.log` and in the list's
/// own log, where the person who comes back to the list reads it.
pub fn refusal_tick(store: &Store, seats: &dyn Seats) {
    if let Some(door) = crate::refusals::door(store) {
        return deaf_tick(store, seats, &door);
    }
    let governors = store.governors();
    for (scope, (n, why)) in crate::refusals::refusing(store) {
        if n < crate::refusals::REFUSED_TICKS {
            continue;
        }
        let Some(seat) = crate::governors::seat_held(&scope, &governors) else {
            // Nobody is in the seat any more: the count belongs to one that is gone.
            crate::refusals::accepted(store, &scope);
            continue;
        };
        // A turn in flight is a seat that is hearing something; leave it.
        if seats.state(&seat.pane) == Some(State::Working) {
            continue;
        }
        // The successor starts its own count.
        crate::refusals::accepted(store, &scope);
        // And not the payload this seat refused (`wsp-694`): what was typed at
        // it is folded, so the successor is told it is there, not typed it.
        seats.fold_typed(store, &scope);
        let line = format!(
            "{scope}: {} refused delivery {n} ticks running ({why}) — ended so a successor is seated",
            seat.pane
        );
        stamp(store, &line);
        if let Some(mut w) = store.worklist(&scope) {
            w.log(&line);
            let _ = store.save_worklist(&w);
        }
        if let Err(e) = crate::cycle::end_seat_when_idle(store, &seat.pane) {
            stamp(store, &format!("{scope}: could not arrange {}'s ending: {e}. `wsp despawn --pane {} --force` ends it", seat.pane, seat.pane));
        }
    }
}

/// [`refusal_tick`] under the orders machine (wsp-125, part 3 of the person's
/// answer on wsp-115): a governor is deaf when its orders reach `failed` at the
/// machine's cap ([`crate::refusals::Door::deaf`]), not when
/// `refused-deliveries.json` counts five, and that file is neither read nor
/// written. The ending is wsp-634's: not mid-turn, said in `cycle.log` and the
/// list's log, the seat ended once and its successor seated by [`seat_vacant`].
fn deaf_tick(store: &Store, seats: &dyn Seats, door: &crate::refusals::Door) {
    let governors = store.governors();
    for scope in governors.keys() {
        let Some(seat) = crate::governors::seat_held(scope, &governors) else { continue };
        let Some(why) = door.deaf(&seat.pane) else { continue };
        if seats.state(&seat.pane) == Some(State::Working) {
            continue;
        }
        if !crate::refusals::first_ending(store, &seat.pane) {
            continue;
        }
        let line = format!(
            "{scope}: {} refused delivery until its order failed at the cap ({why}) — ended so a successor is seated",
            seat.pane
        );
        stamp(store, &line);
        if let Some(mut w) = store.worklist(scope) {
            w.log(&line);
            let _ = store.save_worklist(&w);
        }
        if let Err(e) = crate::cycle::end_seat_when_idle(store, &seat.pane) {
            stamp(store, &format!("{scope}: could not arrange {}'s ending: {e}. `wsp despawn --pane {} --force` ends it", seat.pane, seat.pane));
        }
    }
}

// ---- a shell command waiting on itself ---------------------------------------

/// Where the stalled commands a seat is in are kept: seat → [`Held`].
const STUCK_FILE: &str = "stuck-commands.json";

/// A stalled command a seat is in the middle of.
#[derive(Clone, Debug, PartialEq)]
pub struct Held {
    pub kind: crate::stuck::Kind,
    pub command: String,
    /// When the call started, epoch seconds.
    pub at: i64,
    /// The seat has been told.
    pub told: bool,
}

pub fn held_all(store: &Store) -> std::collections::BTreeMap<String, Held> {
    let read = std::fs::read_to_string(store.state.join(STUCK_FILE))
        .ok()
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok());
    let Some(serde_json::Value::Object(map)) = read else { return Default::default() };
    map.into_iter()
        .filter_map(|(seat, v)| {
            Some((seat, Held {
                kind: crate::stuck::Kind::of_key(v["kind"].as_str()?)?,
                command: v["command"].as_str()?.to_string(),
                at: v["at"].as_i64()?,
                told: v["told"].as_bool().unwrap_or(false),
            }))
        })
        .collect()
}

fn held_save(store: &Store, all: &std::collections::BTreeMap<String, Held>) {
    let _ = std::fs::create_dir_all(&store.state);
    let out: serde_json::Map<String, serde_json::Value> = all
        .iter()
        .map(|(seat, h)| (seat.clone(), serde_json::json!({ "kind": h.kind.key(), "command": h.command, "at": h.at, "told": h.told })))
        .collect();
    let _ = std::fs::write(store.state.join(STUCK_FILE), serde_json::Value::Object(out).to_string());
}

/// The seats in a stalled command now, with the seconds each has held it
/// (`wsp wip`'s `stuck`).
pub fn stuck_seats(store: &Store) -> std::collections::BTreeMap<String, (crate::stuck::Kind, i64)> {
    let now = util::epoch_secs();
    // Under the orders machine the record is the folded `seat.stuck` (wsp-125).
    if crate::refusals::door(store).is_some() {
        return store
            .bindings()
            .keys()
            .filter_map(|seat| {
                let s = crate::stuck::stuck_of_seat(store, seat, now, None).into_iter().find(|s| s.open)?;
                Some((seat.clone(), (s.kind, s.secs)))
            })
            .collect();
    }
    held_all(store).into_iter().map(|(s, h)| (s, (h.kind, (now - h.at).max(0)))).collect()
}

/// **A command waiting on itself, or on a bare `cat`** (`wsp-397`):
/// `compounding-061` sat six minutes in `until ! pgrep -f …`, which finds its
/// own shell. Read off the end of the transcript of each seat in a turn. The
/// first tick that finds a stall in a seat records it, tells the seat what is
/// wrong with it, and says so in `cycle.log`; the tick that finds it over says
/// the seconds it held. `wsp wip` draws the record.
///
/// **The stall is the manager's `seat.stuck`** as folded
/// ([`crate::fold::stall`], wsp-028): no transcript is read and no `ps` run.
/// The shell is the manager's to end; until the protocol carries that ask, the
/// seat is told and the shell left.
pub fn stuck_tick(store: &Store, seats: &dyn Seats) {
    if let Some(door) = crate::refusals::door(store) {
        return stuck_ordered(store, seats, &door, &|seat| {
            crate::stuck::stuck_of_seat(store, seat, util::epoch_secs(), None)
        }, &|_| Vec::new());
    }
    let before = held_all(store);
    stuck_tick_with(
        store,
        seats,
        &|seat| {
            let recorded = before.get(seat).map(|h| (h.command.as_str(), h.at));
            crate::stuck::stuck_of_seat(store, seat, util::epoch_secs(), recorded)
        },
        &|_| Vec::new(),
    );
}

pub fn stuck_tick_with(
    store: &Store,
    seats: &dyn Seats,
    read: &dyn Fn(&str) -> Vec<crate::stuck::Stall>,
    end: &dyn Fn(&str) -> Vec<u32>,
) {
    if let Some(door) = crate::refusals::door(store) {
        return stuck_ordered(store, seats, &door, read, end);
    }
    let before = held_all(store);
    let mut all = before.clone();
    let mut candidates: Vec<String> = store.bindings().keys().cloned().collect();
    candidates.extend(before.keys().cloned());
    candidates.sort();
    candidates.dedup();
    let now = util::epoch_secs();
    for seat in candidates {
        let working = seats.state(&seat).is_some_and(|s| s.turn_in_flight());
        let stalls = if working || before.contains_key(&seat) { read(&seat) } else { Vec::new() };
        let open = stalls.iter().find(|s| s.open).filter(|_| working);
        match (open, before.get(&seat)) {
            (Some(s), Some(h)) if h.at == s.at => {}
            (Some(s), previous) => {
                if let Some(h) = previous {
                    stamp(store, &format!("{seat}: the {} it was in ended after {}s", h.kind.word(), (now - h.at).max(0)));
                }
                let mut held = Held { kind: s.kind, command: s.command.clone(), at: s.at, told: false };
                stamp(store, &format!("{seat}: a command has been {} for {}s: {}", s.kind.word(), s.secs, s.command));
                let ended = match s.kind {
                    crate::stuck::Kind::SelfWait => end(&seat),
                    _ => Vec::new(),
                };
                let what = match ended.as_slice() {
                    [] => String::new(),
                    pids => {
                        let pids = pids.iter().map(u32::to_string).collect::<Vec<_>>().join(", ");
                        stamp(store, &format!("{seat}: ended the shell waiting on itself (pid {pids})"));
                        format!(" wsp ended it (pid {pids}): that is why the call returned with no result; run what you were waiting for again only if it had not finished.")
                    }
                };
                let text = format!("wsp: your command has been {} for {}s — {}.{what} ({})", s.kind.word(), s.secs, s.kind.advice(), s.command);
                held.told = matches!(seats.resend(&seat, &text), Some(Ok(_)));
                all.insert(seat.clone(), held);
            }
            (None, Some(h)) => {
                let secs = stalls.iter().find(|s| s.at == h.at && !s.open).map(|s| s.secs).unwrap_or((now - h.at).max(0));
                stamp(store, &format!("{seat}: the command {} ended after {secs}s held: {}", h.kind.word(), h.command));
                all.remove(&seat);
            }
            (None, None) => {}
        }
    }
    if all != before {
        held_save(store, &all);
    }
}

/// The stall's key in the orders machine: per seat and per the stall's start, so
/// a stall told on one tick and still open on the next is the same order.
fn stall_key(seat: &str, at: i64) -> String {
    format!("stuck:{seat}:{at}")
}

/// [`stuck_tick_with`] under the orders machine (wsp-125, part 4 of the
/// person's answer on wsp-115). `stuck-commands.json` is not read or written:
/// the stall's record is the folded `seat.stuck` (`manager/<host>.stuck.json`,
/// wsp-028) that `read` reports, and whether the seat was told is its stall
/// order's state. The tell is [`crate::refusals::Door::send`] under
/// [`stall_key`], so the tick that finds the stall queues one order and every
/// tick after it while the stall is open sends nothing more, and says nothing
/// more in `cycle.log`.
///
/// A shell `end` ends is said in `cycle.log` and not in the order: the order's
/// words are fixed by the tick that queued it, which runs before the ending so
/// that a repeat tick ends nothing. The daemon's own `end` ends nothing.
fn stuck_ordered(
    store: &Store,
    seats: &dyn Seats,
    door: &crate::refusals::Door,
    read: &dyn Fn(&str) -> Vec<crate::stuck::Stall>,
    end: &dyn Fn(&str) -> Vec<u32>,
) {
    for seat in store.bindings().keys() {
        if !seats.state(seat).is_some_and(|s| s.turn_in_flight()) {
            continue;
        }
        let Some(s) = read(seat).into_iter().find(|s| s.open) else { continue };
        let text = format!("wsp: your command has been {} for {}s — {}. ({})", s.kind.word(), s.secs, s.kind.advice(), s.command);
        let sent = match door.send(seat, &text, &stall_key(seat, s.at)) {
            Ok(sent) => sent,
            Err(e) => {
                stamp(store, &format!("{seat}: a command has been {} for {}s and the seat could not be told: {e}", s.kind.word(), s.secs));
                continue;
            }
        };
        if !sent.fresh {
            continue;
        }
        stamp(store, &format!("{seat}: a command has been {} for {}s: {} (told, order {})", s.kind.word(), s.secs, s.command, sent.id.0));
        if s.kind == crate::stuck::Kind::SelfWait {
            let pids = end(seat);
            if !pids.is_empty() {
                let pids = pids.iter().map(u32::to_string).collect::<Vec<_>>().join(", ");
                stamp(store, &format!("{seat}: ended the shell waiting on itself (pid {pids})"));
            }
        }
    }
}

// ---- a governor seat nobody is in -----------------------------------------

/// A run whose governor seat is standing empty, and whether it is time to fill
/// it.
///
/// **The scope is the one the run's seat was *meant* to be on**, not the first
/// scope that happens to answer — [`crate::cycle::governing_post`] rather than
/// `governing_scope`, and the difference is the whole of `wsp-148`'s second
/// half. A governor whose pane dies is vacated by `reconcile` before this pass
/// runs, so the *filled* chain answers `None` and filling that would hand a run
/// a brand-new seat on the list while the project's seat it was actually using
/// sits empty one step up. Two governors, or one governor and a project nobody
/// is watching; both are worse than the vacancy.
///
/// **That is a list run by hand's case.** A list wsp runs is its own post
/// (`wsp-202`), so `governing_post` names the list and never the project above
/// it, and the project's seat is not this repair's to fill for a run.
///
/// **Another machine's seat is left alone**, which is the one refusal here and
/// the reason [`crate::cmd_govern::host_of`] is asked rather than
/// `seat_of_scope`: a seat on another host reads as no seat to everything local,
/// and a reconciler that filled those would seat a second governor for a run
/// that has one — on the machine that cannot see it.
///
/// **A post nobody has ever filled is seated at once, and a seat that reads
/// empty has to read it [`EMPTY_TICKS`] times.** The two cases have opposite
/// urgencies and the same shape: the first has no pane that could be read empty
/// and no agent that could still be coming up, so there is nothing to wait for
/// and a run that starts tonight starts with somebody; the second has a pane,
/// and a pane is `Empty` between agents.
fn seat_vacant(store: &Store, seats: &dyn Seats, scope: &str, trigger: &str) {
    let governors = store.governors();
    let scope = scope.to_string();
    // **A seat a person stood down stays down, and this is the whole reason the
    // decision is recorded rather than inferred.** `vacate` was `reconcile`'s as
    // well as `--clear`'s, and the two left the same record, so a governor that
    // had died and a position somebody had deliberately left empty read the
    // same. On 2026-10-05 that put `cpd-275` back into a `tooling` seat Ed had
    // closed by hand, two ticks after the close — and `--clear` could not close a
    // seat at all, which is the more serious half: a person had no way to say
    // "nobody governs this" and the reconciler kept spending money to disagree.
    //
    // **Before everything else, including the count.** A seat that is not going
    // to be filled must not be counted towards a threshold that will not be
    // crossed, and must not stamp a line into `cycle.log` claiming a governor is
    // on its way. Silence is the correct report for a decision somebody made.
    if crate::governors::stood_at(&governors, &scope).is_some() {
        return;
    }
    // Somebody else's machine is somebody else's seat. Absent record is ours.
    if governors.contains_key(&scope) && crate::governors::host_of(&governors, &scope) != util::hostname() {
        return;
    }
    let never_filled = !governors.contains_key(&scope);
    // `None` is every reading that means somebody is there, and the one that
    // means nobody can be asked; see `how_it_reads`.
    let Some(word) = how_it_reads(store, seats, &scope) else { return };
    // This pass's own count, and the record's reading of it, from one write.
    let here = crate::governors::count_unseated(store, &scope);
    // **A seat that reads `gone` is not waited on** (`wsp-386`). `Empty` is the
    // reading of a pane between two agents, and that is what the two ticks are
    // for; `Gone` is a pane closed or an agent released, and nobody is coming
    // back to it. Waiting two ticks on it left remote-agents unseated for three
    // hours between two groups, with the only repair a person's `advance`.
    let gone = word == "gone";
    // Not a seat wsp ended itself for a hold: that one did not die.
    let away = governors.get(&scope).is_some_and(|r| r.get(crate::stand_down::AWAY).is_some());
    if gone && !never_filled && !away {
        if let Some(seat) = crate::governors::seat_held(&scope, &governors) {
            note_gone(store, seats, &seat.pane, &format!("the {scope} governor"));
        }
    }
    if !never_filled && !gone && !here.overdue(EMPTY_TICKS) {
        // Said once, on the way out — the pass that noticed is the interesting
        // one, and the next one is already counting.
        if here.unseated == 1 {
            stamp(store, &format!("{}: the seat reads {word} and {trigger}", scope));
        }
        return;
    }
    // **A kind compound cannot run is not reseated, and said once rather than
    // retried.** The successor would start, read `Unknown` for ever and never be
    // confirmed — `tokenhub-spec-sync` paid for exactly that every twenty
    // minutes. Said on the pass that crosses the threshold; `wake::unseated`
    // says it on the seat for as long as it stays true.
    let kind = crate::governors::seat_kind(&governors, &scope);
    if !crate::place_compound::reads_kind(&kind) {
        if here.unseated == if gone { 1 } else { EMPTY_TICKS } {
            stamp(store, &format!("{scope}: the seat reads {word} and {trigger}, but it was a {kind} governor and compound cannot run one — nothing seated"));
        }
        return;
    }
    // The claim is the duplicate guard and it is taken *before* the process
    // starts, because the process is where the seat is written and a tick that
    // arrives in between would find an empty post and start a second one.
    if !crate::governors::claim_seat(store, &scope) {
        return;
    }
    stamp(store, &format!("{scope}: the seat reads {word} and {trigger} — seating a successor"));
    if crate::base::under_test() {
        #[cfg(any(test, feature = "test-support"))]
        crate::cycle::tests::RESEATED.with(|s| s.borrow_mut().push(scope.clone()));
    }
    // A successor that never started is a failed reseat, said with its reason
    // and backed off like one (`wsp-151`): without this the claim timed out in
    // silence and was taken again, and a done list's held sentences read
    // "nobody coming" only once the list closed.
    if let Err(why) = crate::cycle::try_launch(store, &["govern", &scope, "--reseat"]) {
        crate::governors::reseat_failed(store, &scope, &format!("`wsp govern {scope} --reseat` could not be started: {why}"));
    }
}

/// What is in a scope's seat: somebody, nobody, or a reading nobody can give.
///
/// Named `Occupancy` rather than `Reading` because `worklist::Reading` is
/// already the name of a different question in this file — and two readings of
/// two records, one of which had already been spelled wrongly once, is not a
/// thing to make easier.
///
/// **`Vacant` carries the word the reconciler logs** because the two readers that
/// need this question need it for different sentences — one writes to
/// `cycle.log`, the other decides whether to open a pane — and one answer with
/// two renderings is one thing to keep right. See [`reading`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Occupancy {
    /// A pane with an agent in it. Somebody is here and nothing is to be done.
    Occupied,
    /// Nobody — never filled, no pane recorded, a pane with nothing in it, or a
    /// pane that has exited or closed.
    Vacant(&'static str),
    /// No backend can be asked. **Never `Vacant`**, and never read as it: this is
    /// a machine that cannot be seen, and a repair that acted on it would fire
    /// hardest where it knows least.
    Unreadable,
}

/// Whether this scope's seat has somebody in it right now — the one question the
/// reconciler and `wsp govern --reseat` have to answer identically.
///
/// **They did not, and the disagreement was permanent rather than intermittent.**
/// The guard asked whether the *record* names a pane and the reconciler asked
/// whether anything is *in* it. A record naming a pane that has since died
/// answers the first and not the second — which is the original shape of this
/// whole row — so the daemon counted the vacancy, launched the verb, and was
/// refused with *"the seat has somebody in it"*, once a minute, for ever. Live on
/// `tokenhub-spec-sync` at 12:35, whose count reached 54 without the seat ever
/// being filled.
///
/// **The guard refuses exactly what the reconciler would not have asked about**,
/// which is the invariant worth having: `Vacant` is the only answer that lets a
/// pane be opened, so a scope where the two ever part company strands the post
/// rather than double-seating it. `how_it_reads` is this same answer read for the
/// log line, not a second opinion about it.
pub fn reading(store: &Store, seats: &dyn Seats, scope: &str) -> Occupancy {
    // `seat_held` rather than `seat_of_scope(..).or(last_seat(..))`: a record
    // with a workspace and an empty `pane` is a slot nobody is in, and it was
    // `tooling`'s live shape on 2026-10-05.
    let Some(seat) = crate::governors::seat_held(scope, &store.governors()) else {
        return Occupancy::Vacant("unseated");
    };
    match seats.state(&seat.pane) {
        // **`None` is one answer and this is where the two live.** A backend that
        // could not be reached answers `None`, and a backend that has never heard
        // of the pane answers `None` too — `Refusal::NoSeat` is its "not mine".
        // The second is the case this whole row is about: a governor pane that
        // was closed answers it for ever, and a repair that refused to act on it
        // would never have found the one dead seat it exists to replace.
        // [`crate::cycle::Seats::absent`] is the question that tells them apart.
        None if !seats.absent(&seat.pane) => Occupancy::Unreadable,
        None => Occupancy::Vacant("gone"),
        Some(State::Empty) => Occupancy::Vacant("empty"),
        Some(State::Gone) => Occupancy::Vacant("gone"),
        Some(_) => Occupancy::Occupied,
    }
}

/// How a seat reads, when the answer is one this pass acts on — `None` for every
/// state that means somebody is there, and for the one reading that means nobody
/// can ask.
///
/// **A projection of [`reading`], and the reason it is one rather than a second
/// implementation is the failure this row has now produced twice**: two functions
/// answering "is this seat empty" from one record, disagreeing, and the
/// disagreement costing either a governor that was never replaced or a seat that
/// could not be closed. `Idle` is somebody at a prompt and is not this repair's
/// business.
///
/// **A live seat clears the count and nothing else.** Not the claim — a claim is
/// held by a reseat that is running, and the pass that finds the seat filled is
/// the only evidence there will be that it worked. Clearing it would be clearing
/// the receipt and would let a second successor into a slot that has just proved
/// it can hold one.
fn how_it_reads(store: &Store, seats: &dyn Seats, scope: &str) -> Option<&'static str> {
    match reading(store, seats, scope) {
        Occupancy::Vacant(word) => Some(word),
        Occupancy::Occupied => {
            crate::governors::forget_unseated(store, scope);
            None
        }
        Occupancy::Unreadable => None,
    }
}

// ---- the person's agent seat (wsp-878) -------------------------------------

/// Whether this wsp owes its person's agent a seat: the agent is enabled here,
/// the wsp is logged in to a hub, and the hub connection is on
/// (docs/personal-agents.md, "Phase 1 on the hub").
pub fn agent_seat_owed(store: &Store) -> bool {
    wsp_store::agent_seat::setting(store).enabled
        && crate::address::logged_in_user().is_some()
        && crate::addon::get().active(store)
}

/// The keep-alive of the agent seat: the governors' reseat ([`seat_vacant`])
/// for a second kind of standing seat, which holds no row and no claim.
///
/// - **Owed, and the recorded pane reads gone** (or `Empty` for
///   [`EMPTY_TICKS`] passes): the record is cleared and a start is launched in
///   the same pass, so an ended seat is reseated within a tick.
/// - **Owed, and nothing recorded**: a start is claimed on the record
///   ([`wsp_store::agent_seat::claim`]) and `wsp agent seat --key <key>` is
///   launched through this machine's manager. The key is the duplicate guard:
///   a pass while that process runs finds the claim, a replay of the process
///   finds its key already begun, and the pane is written before the agent
///   starts. A launch that fails keeps the claim, says why in `cycle.log`, and
///   is tried again once the claim goes stale.
/// - **Not owed, and a pane recorded**: its ending is arranged for its next
///   idle ([`end_agent_seat`]), as `wsp hub disable` ends shared rows' seats.
/// - **Owed, and the recorded pane alive**: the seat is given its order again
///   where the mandate or the share marks changed since its last one
///   ([`Seats::reorder_agent`], wsp-652), keyed so a change is sent once.
/// - **A pane nobody can read** is left alone, as a governor's is.
pub fn agent_seat_tick(store: &Store, seats: &dyn Seats) {
    use wsp_store::agent_seat;
    let owed = agent_seat_owed(store);
    if let Some(rec) = agent_seat::read(store) {
        let word = match seats.state(&rec.pane) {
            None if !seats.absent(&rec.pane) => return,
            None | Some(State::Gone) => "gone",
            Some(State::Empty) => "empty",
            Some(_) => {
                agent_seat::forget_empty(store);
                match owed {
                    // A seat that reads alive and is owed is told a changed
                    // mandate, once per change (wsp-652).
                    true => {
                        seats.reorder_agent(store);
                    }
                    false => {
                        end_agent_seat(store, seats, "no longer owed");
                    }
                }
                return;
            }
        };
        if word == "empty" && owed && agent_seat::count_empty(store) < EMPTY_TICKS {
            return;
        }
        // A pane with a shell and no agent is closed, not left as a stray.
        if word == "empty" {
            let _ = seats.end_when_idle(store, &rec.pane);
        }
        agent_seat::clear(store);
        stamp(store, &format!("the agent seat {} reads {word}: its record is cleared", rec.pane));
    } else if !owed {
        // A start that failed and nothing owes again: nothing is left to back off.
        if agent_seat::start(store).is_some_and(|s| s.failed.is_some()) {
            agent_seat::clear(store);
        }
        return;
    }
    if !owed {
        return;
    }
    let Some(key) = agent_seat::claim(store) else { return };
    let user = crate::address::logged_in_user().unwrap_or_default();
    stamp(store, &format!("agent:{user} is owed a seat — starting one ({key})"));
    if crate::base::under_test() {
        #[cfg(any(test, feature = "test-support"))]
        crate::cycle::tests::AGENT_STARTS.with(|s| s.borrow_mut().push(key.clone()));
    }
    if let Err(why) = crate::cycle::try_launch(store, &["agent", "seat", "--key", &key]) {
        let why = format!("`wsp agent seat` could not be started: {why}");
        agent_seat::start_failed(store, &key, &why);
        stamp(store, &format!("agent:{user}: the seat's start failed — {why}"));
    }
}

/// The keep-alive's second half (wsp-879): while the agent is owed, an ask
/// that has sat at `delivered` in its inbox for this wsp's bound
/// ([`wsp_store::agent_seat::Setting::ask_bound`]) is queued for the person,
/// through the hub as the person's login ([`crate::addon::SharedWork::leg`]).
/// Never a `deliver: agent_only` message
/// ([`crate::cmd_message::queue_unanswered`]). The ids moved.
pub fn queue_unanswered_asks(store: &Store, now: i64) -> Vec<String> {
    if !agent_seat_owed(store) {
        return Vec::new();
    }
    let bound = wsp_store::agent_seat::setting(store).ask_bound();
    let addon = crate::addon::get();
    let queue = |id: &str, why: &str| addon.leg(store, id, wsp_store_contract::Leg::Queued, Some(why));
    crate::cmd_message::queue_unanswered(store, now, bound, &queue)
}

/// What the agent seat's usage was last reported at, under the state dir: the
/// pane, its start's epoch, and the turns and cost its `burn.json` said then.
pub const USAGE_REPORTED_FILE: &str = "agent-usage-reported.json";

/// The turns and spend a seat's tally `burn` (`burn.json`, folded) holds past
/// what was reported (`last`, a [`USAGE_REPORTED_FILE`] record) for `pane`:
/// the delta to report, and the record to keep once it is. `turns` counts
/// every turn the seat began; `cost` is its current start's, so a new epoch
/// counts from 0. A different pane counts from what was there when it was
/// first seen, so turns another seat took are not the agent's.
pub fn usage_delta(pane: &str, burn: &serde_json::Value, last: &serde_json::Value) -> ((u64, u64), serde_json::Value) {
    let n = |v: &serde_json::Value, k: &str| v.get(k).and_then(serde_json::Value::as_u64).unwrap_or(0);
    let (turns, cost, epoch) = (n(burn, "turns"), n(burn, "cost"), n(burn, "epoch"));
    let same_pane = last.get("pane").and_then(serde_json::Value::as_str) == Some(pane);
    let now = serde_json::json!({ "pane": pane, "epoch": epoch, "turns": turns, "cost": cost });
    if !same_pane {
        // A seat first seen: what it holds now is from before it was the agent's
        // or before this was counted, and only what follows is reported.
        return ((0, 0), now);
    }
    let d_turns = turns.saturating_sub(n(last, "turns"));
    let d_cost = match n(last, "epoch") == epoch {
        true => cost.saturating_sub(n(last, "cost")),
        false => cost,
    };
    ((d_turns, d_cost), now)
}

/// The keep-alive's third half (wsp-990): the agent seat's turns and spend
/// since the last pass, reported through
/// [`crate::addon::SharedWork::agent_usage`] to the day's count of its person,
/// which the agent's reply guard reads back
/// ([`crate::cmd_message::agent_guard`]). A report the shared side refuses is
/// counted on this machine instead ([`crate::addon::local_usage`]), which the
/// guard falls back to when the shared side does not answer. The delta, where
/// the tally moved.
pub fn report_agent_usage(store: &Store) -> Option<(u64, u64)> {
    let rec = wsp_store::agent_seat::read(store)?;
    let burn = crate::fold::burn_of(store, &rec.pane);
    let path = store.state.join(USAGE_REPORTED_FILE);
    let last: serde_json::Value = std::fs::read_to_string(&path).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
    let ((turns, spend), now) = usage_delta(&rec.pane, &burn, &last);
    if now == last {
        return None;
    }
    if turns > 0 || spend > 0 {
        match crate::addon::get().agent_usage(store, turns, spend) {
            Ok(u) => {
                let (max_turns, max_spend) = crate::cmd_message::agent_caps(&u);
                stamp(store, &format!(
                    "agent usage reported: +{turns} turns, +{} · today {}/{max_turns} turns, {}/{}",
                    crate::cmd_message::dollars(spend),
                    u.turns,
                    crate::cmd_message::dollars(u.spend_micros),
                    crate::cmd_message::dollars(max_spend)
                ));
            }
            Err(why) => {
                // Counted here too, so the guard's fallback still sees it.
                crate::addon::local_usage(store, turns, spend);
                stamp(store, &format!("agent usage not reported (+{turns} turns): {why} — counted on this machine"));
            }
        }
    }
    let _ = crate::store::write_atomic(&path, &now.to_string());
    Some((turns, spend))
}

/// End the agent seat at its next idle, and clear its record once that is
/// arranged: `wsp agent disable`, `wsp hub disable` and `wsp logout` call it
/// with why, and the keep-alive does for a seat no longer owed. The despawn it
/// arranges owns the pane from then on, so the pane stops speaking as the
/// agent at once. `None` when no seat is recorded; `Err` keeps the record, so
/// the next pass tries again.
pub fn end_agent_seat(store: &Store, seats: &dyn Seats, why: &str) -> Option<Result<String, String>> {
    end_agent_seat_with(store, &|pane| seats.end_when_idle(store, pane), why)
}

/// [`end_agent_seat`] with the ending's own act, for a caller that ends seats
/// its own way (`wsp hub disable`'s, which a test replaces).
pub fn end_agent_seat_with(store: &Store, end: &dyn Fn(&str) -> Result<(), String>, why: &str) -> Option<Result<String, String>> {
    let rec = wsp_store::agent_seat::read(store)?;
    Some(match end(&rec.pane) {
        Ok(()) => {
            wsp_store::agent_seat::clear(store);
            stamp(store, &format!("the agent seat {} ends at its next idle: {why}", rec.pane));
            Ok(rec.pane)
        }
        Err(e) => {
            stamp(store, &format!("the agent seat {}'s ending could not be arranged ({why}): {e}", rec.pane));
            Err(e)
        }
    })
}

// ---- a member whose agent is not working on it ----------------------------

/// The claim is held and the seat is not going to finish the work: the agent
/// has exited, or it has sat at a prompt past [`STALLED_AFTER`] with the row
/// still at `doing`.
///
/// **A seat that reads `Gone` is put back at once and not told** (`wsp-597`);
/// the rest of this paragraph is about `Idle`.
///
/// **Tell first, then respawn, and only after the threshold.** The order is the
/// whole of it: an agent that exited mid-turn takes its uncommitted thinking
/// with it, and a respawn hands the next one a fresh context rather than the
/// one halfway through the work. `wsp tell` is the repair for a stopped turn
/// and costs nothing, so it goes first and the respawn is the fallback for
/// when the tell did not take — which on a dead seat is immediately, and on a
/// stalled one is a threshold later.
///
/// **The respawn is on the same branch and the same tree, and gets there by not
/// touching either.** The branch is named after the task and the tree is at
/// `.worktrees/<task>`, so [`crate::cycle::step`] taking the member again opens
/// the seat it opened last time. What has to happen first is ending the dead
/// one, and that is [`crate::cycle::despawn`] — the agent, the claim and the
/// tree, with the tree kept when it has uncommitted work in it, which is said
/// in `cycle.log` and never left silent.
fn gone_member(store: &Store, seats: &dyn Seats, w: &Worklist, at: usize, pos: &Position) {
    let asks = crate::waiting::Asks::read(store);
    for s in pos.members.iter().filter(|s| !s.finished()) {
        let Some(t) = store.find_task(&s.id) else { continue };
        if t.status() != Status::Doing {
            continue;
        }
        // A claim is the precondition and the seat is not: only a member
        // somebody is holding can have lost the agent that was holding it.
        if !store.claims().contains_key(&t.id) {
            continue;
        }
        let Some(seat) = store.panes_for_task(&t.id).first().cloned() else {
            // Held, and unbound. A claim whose pane is gone with no
            // `wsp reconcile` to rebuild the binding — reported and never
            // respawned on, because there is no seat to end and the tree may be
            // somebody's.
            stamp(store, &format!(
                "{} group {at}: {} is held but no seat is bound to it — `wsp reconcile` rebuilds that from the claim",
                w.id, t.id
            ));
            continue;
        };
        // **A leg's seat is no member's** (`wsp-334`), nor is any seat on a row
        // that has handed itself to its legs. The leg's own paths end it:
        // `cycle::legs_finished` once it is done, `closing::tick` once it
        // stops without closing. Read here, wsp-030's legs were told "finish,
        // land and review" (a member's rule), ended as members, and the person
        // was flagged "needs a person" for a row whose finish leg submits.
        if crate::leg_seat::handed_to_legs(&t) || crate::leg_seat::a_parts_seat(store, &t, &seat) {
            continue;
        }
        let state = match seats.state(&seat) {
            Some(s) => s,
            None => continue,
        };
        // **Waiting is not idle, and it is asked of the one reading every other
        // reader asks** (`wsp-172`). `cpd-254` was ended here on 2026-10-05 at a
        // seat the attention pass had been calling `needs-a-person` for seven
        // hours. A seat on a prompt, or behind its own open `wsp ask`, is held
        // with no ceiling: telling it types at a dialog or talks over the answer
        // it is waiting for, and ending it throws away the turn the question was
        // asked from. Said once per spell — the row's marker is what makes it
        // once — and the spell itself clears the told-mark (see [`noticed`]), so
        // a seat that stops waiting is told before it can be ended.
        //
        // **And a seat waiting on itself is held without a word to the seat**
        // (`wsp-214`): a member idle on its own background shell was told to
        // finish and raised to the governor three times in two days, while the
        // shell that would wake it was still running. The row still gets its
        // line — it is what restarts the stall clock, so a member told before
        // its verify is not ended the moment the verify wakes it — and the
        // governor gets nothing, because nobody owes the seat anything.
        let shells = match state {
            State::Idle => seats.shells(&[&seat]),
            _ => Default::default(),
        };
        if let Some(wait) = crate::waiting::reading(Some(state), &asks, &shells, &seat, &t.id) {
            let said = format!("{WAITING} {} — the run will not tell it or end it while it waits", wait.sentence());
            if told_once(store, &t.id, &said) {
                stamp(store, &format!(
                    "{} group {at}: {} ({seat}) is {} — not told and not ended, and held for as long as it waits",
                    w.id, t.id, wait.sentence()
                ));
                // **A prompt on its screen is raised at once, with its text**
                // (`wsp-616`): to whom the route names. Routed to a seat, the
                // raise has told it; the list's line below is for a prompt
                // routed to the person, and for the other waits.
                let routed = match wait.why {
                    crate::waiting::Why::Prompt => {
                        let screen = seats.screen(&seat);
                        Some(crate::waiting::raise_prompt(store, &seat, crate::message::About::Task(t.id.clone()), &t.id, screen.as_deref(), Some(w)))
                    }
                    _ => None,
                };
                if wait.owed() && !matches!(routed, Some(crate::waiting::On::Seat(_))) {
                    crate::cycle::tell(store, w, &format!(
                        "{} in the {} run is {} ({}). The run holds it with no ceiling: it is not told \
                         to finish and it is not ended. `wsp peek {}` shows its screen.",
                        t.id, w.id, wait.sentence(), wait.word(), t.id
                    ));
                } else if matches!(wait.why, crate::waiting::Why::Shell(_)) {
                    // **The turn's end says what the turn said, even while held**
                    // (`wsp-581`). Nobody owes the seat anything, but its last
                    // paragraph may be a question no ask carries, and a prompt is
                    // read by nobody. One line, once per spell; the governor
                    // judges it, and a list with none lands it on the panel.
                    let words = seats.last_words(&seat);
                    crate::cycle::tell(store, w, &wait.turn_over(&t.id, &seat, words.as_ref()));
                }
            }
            continue;
        }
        // **A turn that ended wanting somebody is raised at once** (`wsp-606`).
        // `compounding-447` was denied a `git checkout` by auto mode, ended its
        // turn on "I'm stopping here for your decision" in prose, and sat 4 m 20 s
        // with nothing raised: the push below waits out the window, and the
        // list's governor seat was empty. A request in the turn's last words,
        // or a call the turn was refused, goes to the governor when one is
        // seated, else to the person as an ask — once per stop.
        let end = match state {
            State::Idle => seats.turn_end(&seat),
            _ => None,
        };
        if let Some(end) = end.as_ref().filter(|e| e.wants()) {
            raise_turn_end(store, w, at, &t.id, &seat, end);
        }
        // **A turn that stopped wanting nobody, with the row still at doing, is
        // told at once what its exit is missing** (`wsp-616`): no exit at
        // `$WSP_EXIT`, or the dry run's refusal lines, then `wsp submit`. Once
        // per stop, a stop of this seat's own (never one from before its
        // start); the end-and-restart window still runs from the first tell.
        let stop = end.as_ref().filter(|e| !e.wants() && started_at(&t).is_none_or(|s| e.at >= s));
        if let (State::Idle, Some(stop)) = (state, stop) {
            let window_open = noticed(&t).is_none_or(|since| since + STALLED_AFTER > util::epoch_secs());
            if window_open && tell_at_stop(store, w, at, &t, &seat, stop.at) {
                continue;
            }
        }
        let gone = match state {
            State::Gone => true,
            State::Idle => match noticed(&t) {
                // Never told: at a prompt, on the clock, nothing said yet — unless
                // the run started it within the threshold. A seat comes up
                // reading `idle` before its agent has drawn a thing (a blank
                // screen matches no detection rule), and on 2026-10-05 a member
                // started at 07:55:37 was told and ended inside a minute.
                //
                // **The clock is the seat's going idle, where its hooks say when**
                // (`wsp-606`): its `Stop`, never earlier than its start. Measured
                // from the start, a seat that idled nine minutes into its turn was
                // pushed within a minute and one that idled thirty seconds in
                // waited nearly ten.
                None => idle_since(&t, end.as_ref()).is_none_or(|at| at + STALLED_AFTER <= util::epoch_secs()),
                Some(since) => since + STALLED_AFTER <= util::epoch_secs(),
            },
            // Working is a turn in flight and `Starting` is an agent still
            // coming up. Both are somebody else's business.
            _ => false,
        };
        if !gone {
            continue;
        }

        let word = state.as_str();
        if state == State::Gone {
            note_gone(store, seats, &seat, &t.id);
        }
        let already = noticed(&t);
        // **Closing for the seat** (`wsp-374`): a session that ended with its
        // row at `doing`, or a seat still idle a window after it was told, has a
        // review wsp can type for it when the verdict is written and the tree is
        // clean at a commit — and a person to flag when it cannot. Asked before
        // the seat is ended, because ending it throws the verdict away.
        let ended = state == State::Gone;
        let second = already.is_some_and(|since| since + STALLED_AFTER <= util::epoch_secs());
        // **Uncommitted work in its tree is asked about, not ended**
        // (`compound-react-041`): `compound-react-024`'s first seat was ended
        // here with seven uncommitted paths, 32 minutes of an attempt, and
        // nobody was asked. Ending throws away the context the paths were made
        // in, and a review cannot be typed over them; the run holds the seat
        // and asks once per spell (the one ask: the close below would flag the
        // same tree a second time). Asked of the person, the ask is a question
        // the seat waits on, held above like any other until it is answered;
        // asked of a governor, it is a line, and the seat is ended on the
        // first tick its tree is clean. A seat that is `Gone` has no context
        // left to keep.
        if second && !ended {
            if let Some((n, tree)) = uncommitted_tree(store, &t.id) {
                ask_before_ending(store, w, at, &t.id, &seat, n, &tree);
                continue;
            }
        }
        if ended || second {
            let idle = already.map(|since| (util::epoch_secs() - since + STALLED_AFTER) / 60).unwrap_or(0);
            let why = if ended { crate::closing::Why::Ended } else { crate::closing::Why::Idle(idle) };
            if crate::closing::close_member(store, &t, &seat, why) {
                stamp(store, &format!("{} group {at}: {} ({seat}) was closed by wsp from its verdict — {}", w.id, t.id, why_words(ended, idle)));
                continue;
            }
        }
        if ended {
            // **A seat that reads `Gone` is not told** (`wsp-597`). Its session has
            // ended and a tell to it is refused as undeliverable, so telling first
            // and waiting [`STALLED_AFTER`] was ten minutes of nothing:
            // `compound-985` stood 10m46s on it while `wsp-385`, sent back in
            // the same burst, was started again in three. The verdict, if there
            // is one, was asked for above; what is left is ending the seat,
            // putting the row back, and the run starting it on its next step.
            // The tell-then-wait stays for `Idle`, a seat that can hear.
            stamp(store, &format!(
                "{} group {at}: {} ({seat}) reads gone — its session has ended and cannot be told; putting the row back, and the run starts it again",
                w.id, t.id
            ));
            put_back(store, &t.id);
            crate::cycle::despawn(store, &t.id);
            continue;
        }
        if already.is_some_and(|since| since + STALLED_AFTER <= util::epoch_secs()) {
            // Told once, still not working. End it, put the row back where a
            // start can take it, and let the run start it again — the same
            // branch, the same tree, a fresh agent.
            //
            // **The status moves back to `todo` and not left at `doing`,** and
            // that is not tidiness. `cycle::take_member` may take a `doing` row
            // again only while `started by wsp:` is its last word, and the
            // notice line this repair wrote is now the last word — so leaving it
            // at `doing` is a row nothing can start, and the reconciler has
            // replaced a stalled agent with a stalled row. It is the same move
            // `cycle::spawn` makes for a start that failed.
            stamp(store, &format!(
                "{} group {at}: {} was told to finish or say why and its seat still reads {word} — ending it, and the run starts it again",
                w.id, t.id
            ));
            put_back(store, &t.id);
            crate::cycle::despawn(store, &t.id);
            return;
        }

        // The record first, under the lock and re-read inside it, so two ticks
        // racing cannot both tell.
        let id = t.id.clone();
        let wrote = store.locked(|| {
            let Some(mut t) = store.find_task(&id) else { return false };
            if noticed(&t).is_some() {
                return false;
            }
            t.log(&format!(
                "{NOTICED} {word} with this row still at doing — told it to finish, land and review, or say what is left"
            ));
            t.touch();
            store.save_task(&t).is_ok()
        });
        if !wrote {
            continue;
        }
        stamp(store, &format!("{} group {at}: {} reads {word} ({seat}) with nothing working on it — telling it", w.id, id));
        tell_member(store, &id, &exit_tell(store, &t));
        crate::cycle::tell(store, w, &format!(
            "{} in the {} run is at doing with nothing working on it — its seat reads {word} and it \
             has been told to finish, land and review, or say what is left. `wsp show {}` has its row.",
            id, w.id, id
        ));
    }
}

/// The marker in a member's `## Log` for an idle member past its window that
/// was not ended because its tree has uncommitted work (`compound-react-041`).
const DIRTY_HELD: &str = "wsp: idle past its window with uncommitted work in its tree — not ended";

/// The uncommitted paths in a member's own tree, and the tree, contracted —
/// `None` when it is clean or not the member's own (`.worktrees/<id>`, as
/// [`crate::cycle::despawn`] reads it: a tree named otherwise is somebody
/// else's to answer for).
fn uncommitted_tree(store: &Store, id: &str) -> Option<(usize, String)> {
    let cwd = store.claims().get(id)?.get("cwd")?.as_str().map(util::expand)?;
    let dir = std::path::Path::new(&cwd);
    if dir.file_name().and_then(|n| n.to_str()) != Some(id) {
        return None;
    }
    let n = crate::cmd_checkout::uncommitted(dir);
    (n > 0).then(|| (n, util::contract(dir)))
}

/// An idle member past its window, its tree holding `n` uncommitted paths: not
/// ended, and asked about once per spell (since its last start, wait or tell) —
/// to the list's governor when one is seated, else to the person.
fn ask_before_ending(store: &Store, w: &Worklist, at: usize, id: &str, seat: &str, n: usize, tree: &str) {
    use crate::message::{self, About, Kind, Message, Party, Waiting};
    let wrote = store.locked(|| {
        let Some(mut t) = store.find_task(id) else { return false };
        let mut asked = false;
        for l in t.section("Log").unwrap_or_default().lines() {
            if fresh_start(l) || l.contains(WAITING) || l.contains(NOTICED) {
                asked = false;
            } else if l.contains(DIRTY_HELD) {
                asked = true;
            }
        }
        if asked {
            return false;
        }
        t.log(&format!("{DIRTY_HELD} ({n} path(s) in {tree}); asked first"));
        t.touch();
        store.save_task(&t).is_ok()
    });
    if !wrote {
        return;
    }
    let governor = crate::cycle::governor_seated(store, w);
    let to = if governor { "the governor" } else { "the person" };
    stamp(store, &format!(
        "{} group {at}: {id} ({seat}) was told to finish and still reads idle, with {n} uncommitted path(s) in {tree} — not ending it; asked {to} first",
        w.id
    ));
    let text = format!(
        "{id} ({seat}) in the {} run was told to finish and still reads idle, and its tree {tree} has {n} uncommitted path(s). \
         The run does not end it while they stand. `wsp despawn {id}` ends it (the tree is kept for the next start), \
         `wsp tell {id} \"…\"` reaches it, `wsp peek {id}` shows its screen.",
        w.id
    );
    if governor {
        crate::cycle::tell(store, w, &text);
        return;
    }
    let q = Message::question(Party::wsp(), Kind::Note, &text, Waiting::new(seat, id))
        .about(About::Task(id.to_string()))
        .for_the_person();
    if let Err(e) = message::raise(store, &q) {
        stamp(store, &format!("{} group {at}: {id}'s uncommitted work could not be raised to the person: {e}", w.id));
    }
}

/// The marker in a member's `## Log` saying its turn ended wanting somebody
/// and was raised (`wsp-606`), with the stop it was about — so one stop is
/// raised once, and the next stop is a new one.
const TURN_RAISED: &str = "wsp: its turn ended wanting somebody";

/// The marker in a member's `## Log` for a tell at a later stop than the
/// first (`wsp-616`): the first is a [`NOTICED`] line, which starts the window.
const STOP_TOLD: &str = "wsp: told at its stop what its exit is missing";

/// What a member at `doing` is told when its turn stops with no exit accepted.
fn exit_tell(store: &Store, t: &Task) -> String {
    let what = format!("{} (at doing; nobody else is waiting on it)", t.id);
    crate::closing::exit_tell(store, crate::closing::Kind::Member, &t.id, started_at(t), &what, STALLED_AFTER / 60)
}

/// Tell a member whose turn stopped at `stop` what its exit is missing, once
/// per stop (`wsp-616`). The first tell since its start (or its last wait) is
/// the [`NOTICED`] line the end-and-restart window runs from; a later stop is
/// a [`STOP_TOLD`] line, so the window is not moved. False when this stop was
/// told already.
fn tell_at_stop(store: &Store, w: &Worklist, at: usize, t: &Task, seat: &str, stop: i64) -> bool {
    let key = format!("(stop {stop})");
    let id = t.id.clone();
    let mut first = false;
    let wrote = store.locked(|| {
        let Some(mut t) = store.find_task(&id) else { return false };
        let mut told = false;
        for l in t.section("Log").unwrap_or_default().lines() {
            if fresh_start(l) || l.contains(WAITING) {
                told = false;
            } else if l.contains(&key) {
                told = true;
            }
        }
        if told || t.status() != Status::Doing {
            return false;
        }
        first = noticed(&t).is_none();
        t.log(&match first {
            true => format!("{NOTICED} idle at its stop with this row still at doing — told what its exit is missing {key}"),
            false => format!("{STOP_TOLD} {key}"),
        });
        t.touch();
        store.save_task(&t).is_ok()
    });
    if !wrote {
        return false;
    }
    stamp(store, &format!("{} group {at}: {id} ({seat}) stopped with no exit accepted — telling it what is missing", w.id));
    tell_member(store, &id, &exit_tell(store, t));
    if first {
        crate::cycle::tell(store, w, &format!(
            "{id} in the {} run stopped its turn at doing with no exit accepted — it has been told what its exit is \
             missing and `wsp submit {id}`. `wsp show {id}` has its row.",
            w.id
        ));
    }
    true
}

/// When an idle member went idle: its seat's `Stop`, never before the row's
/// start; the start alone where no hook says.
fn idle_since(t: &Task, end: Option<&crate::waiting::TurnEnd>) -> Option<i64> {
    let start = started_at(t);
    match (end.map(|e| e.at), start) {
        (Some(stop), Some(start)) => Some(stop.max(start)),
        (Some(stop), None) => Some(stop),
        (None, start) => start,
    }
}

/// Raise a member's turn that ended on a request or a denied call, once per
/// stop: to the list's governor when one is seated, else to the person as an
/// ask, carrying the seat's last words (`wsp-606`).
fn raise_turn_end(store: &Store, w: &Worklist, at: usize, id: &str, seat: &str, end: &crate::waiting::TurnEnd) {
    use crate::message::{self, About, Kind, Message, Party, Waiting};
    let key = format!("{TURN_RAISED} (stop {})", end.at);
    let governor = crate::cycle::governor_seated(store, w);
    let to = if governor { "the governor" } else { "the person" };
    let wrote = store.locked(|| {
        let Some(mut t) = store.find_task(id) else { return false };
        if t.section("Log").is_some_and(|l| l.contains(&key)) {
            return false;
        }
        t.log(&format!("{key} — raised to {to}"));
        t.touch();
        store.save_task(&t).is_ok()
    });
    if !wrote {
        return;
    }
    let how = match (end.denied, end.words.as_ref().is_some_and(|w| w.asks)) {
        (true, true) => "after a call it made was denied, asking for something",
        (true, false) => "after a call it made was denied",
        _ => "asking for something",
    };
    let said = match &end.words {
        Some(words) => format!("\"{}\"", words.text),
        None => "(no text in its last turn)".to_string(),
    };
    let text = format!(
        "{id} ({seat}) ended its turn {how}, and raised no ask; its last words: {said}. \
         Nothing is working on it until somebody answers: `wsp tell {id} \"…\"` reaches it, `wsp peek {id}` shows its screen."
    );
    stamp(store, &format!("{} group {at}: {id} ({seat}) ended its turn {how} — raised to {to}", w.id));
    if governor {
        crate::cycle::tell(store, w, &text);
        return;
    }
    let q = Message::question(Party::wsp(), Kind::Note, &text, Waiting::new(seat, id))
        .about(About::Task(id.to_string()))
        .for_the_person();
    if let Err(e) = message::raise(store, &q) {
        stamp(store, &format!("{} group {at}: {id}'s turn end could not be raised to the person: {e}", w.id));
    }
}

const GONE_FILE: &str = "gone-seats.json";

/// Two gone seats this close together are one event, not two (`wsp-597`).
const BURST_WITHIN: i64 = 5 * 60;

/// How long a first sighting is remembered, so a seat read gone on every tick
/// is said once.
const GONE_KEEP: i64 = 30 * 60;

/// The host's side of a seat's death, as far as the host keeps it: the load
/// and the free memory now, which is the nearest reading to the moment.
fn host_words() -> String {
    if crate::base::under_test() {
        return "host readings not taken".to_string();
    }
    let load = crate::throttle::load_avgs()
        .map_or("load unread".to_string(), |(a, b, c)| format!("load {a:.1} {b:.1} {c:.1}"));
    let mem = crate::throttle::mem_free_now().map_or("free memory unread".to_string(), |p| format!("{p}% memory free"));
    format!("{load}, {mem}")
}

/// **A seat's first reading of `gone` goes in `cycle.log` with what the host
/// knows of how it ended, and a second inside five minutes is a burst**
/// (`wsp-597`). Four claude sessions ended inside two and a half minutes on
/// 2026-11-05 and nothing kept said whether it was a crash, a memory kill or a
/// restart of the terminal server; a burst across lists points at the machine.
///
/// **Exit status and signal are not known to this process.** The agent is a
/// child of the terminal server, not of the daemon, and a pane that reads `gone`
/// has already lost the status; the line says so rather than leaving it out, and
/// says whether the pane itself is still on a backend, which tells an agent that
/// exited in a pane that stayed from a pane that was closed.
fn note_gone(store: &Store, seats: &dyn Seats, seat: &str, who: &str) {
    let now = util::epoch_secs();
    let path = store.state.join(GONE_FILE);
    let mut all: std::collections::BTreeMap<String, (i64, String)> =
        std::fs::read_to_string(&path)
            .ok()
            .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
            .and_then(|v| v.as_object().cloned())
            .map(|m| m.into_iter().filter_map(|(k, v)| Some((k, (v["at"].as_i64()?, v["who"].as_str()?.to_string())))).collect())
            .unwrap_or_default();
    all.retain(|_, (at, _)| *at + GONE_KEEP > now);
    if all.contains_key(seat) {
        return;
    }
    let others: Vec<String> = all
        .iter()
        .filter(|(_, (at, _))| *at + BURST_WITHIN > now)
        .map(|(s, (_, w))| format!("{w} ({s})"))
        .collect();
    all.insert(seat.to_string(), (now, who.to_string()));
    let _ = std::fs::create_dir_all(&store.state);
    let out: serde_json::Map<String, serde_json::Value> =
        all.iter().map(|(s, (at, w))| (s.clone(), serde_json::json!({ "at": at, "who": w }))).collect();
    let _ = std::fs::write(&path, serde_json::Value::Object(out).to_string());

    let pane = if seats.absent(seat) {
        "the pane is on no backend any more"
    } else {
        "the pane is still there with its agent exited"
    };
    stamp(store, &format!(
        "{who} ({seat}) reads gone — how it ended: exit status and signal are not kept by the host; {pane}; {}",
        host_words()
    ));
    if !others.is_empty() {
        stamp(store, &format!(
            "burst: {} seats gone inside {} minutes — {}, {who} ({seat}) — a burst across seats points at the machine, not the rows",
            others.len() + 1,
            BURST_WITHIN / 60,
            others.join(", ")
        ));
    }
}

fn why_words(ended: bool, idle: i64) -> String {
    if ended { "session ended".to_string() } else { format!("seat idle {idle}m") }
}

/// Put a member back where a start can take it, and say why on its row.
///
/// **The same move [`crate::cycle::spawn`] makes when a start fails**, and for
/// the same reason: `take_member` recognises its own start by the last word of
/// the log, and anything written after it — a notice, a note, a governor's
/// correction — means the next advance reads the row as somebody else's.
fn put_back(store: &Store, id: &str) {
    let id = id.to_string();
    store.locked(|| {
        let Some(mut t) = store.find_task(&id) else { return false };
        if t.status() == Status::Todo {
            return false;
        }
        t.set_status(Status::Todo);
        t.log("wsp put this back: the agent it was started on is gone, and the run will start it again");
        t.touch();
        store.save_task(&t).is_ok()
    });
}

/// When this member was last told its agent was not working on it, read back
/// off its own `## Log`.
///
/// `None` for a member never told, which is what makes the tell fire once. The
/// date is the log line's own stamp — `- <iso> wsp: …` — and `split_whitespace`
/// on a body written by [`crate::model::append_dated`] is reading a format this
/// module also writes through.
///
/// **Only since the member's last start — the run's, or any claim — or its
/// last spell of waiting**
/// (`wsp-171`'s second and third shapes). The mark was read from anywhere in
/// the log, so the run started `wsp-148` again at 07:55:37 on 2026-10-05 and
/// the mark its predecessor earned at 23:35 the night before ended the fresh
/// agent a second later — every minute, for six minutes, until a hand `hold`
/// and `go`. A start is a new agent that has been told nothing, and a seat that
/// was waiting was not stalled while it waited.
fn noticed(t: &Task) -> Option<i64> {
    let log = t.section("Log")?;
    let mut since = None;
    for l in log.lines() {
        if fresh_start(l) || l.contains(WAITING) {
            since = None;
        } else if l.contains(NOTICED) {
            since = stamp_of(l);
        }
    }
    since
}

/// What the run has said to this row's seat since its newest start, off the
/// row's own `## Log` (`wsp-552`): `wip`'s `wait` reads it so a person sees
/// `told to finish`, `sent back 20s ago: reseating` or a send-back that never
/// reached the pane without opening the row.
///
/// The same marks this module and [`crate::cycle`] write and act on, read the
/// way [`noticed`] reads its own: a fresh start clears every one, and a spell
/// of waiting clears the told-mark.
pub fn run_said(t: &Task) -> crate::waiting::Said {
    let mut said = crate::waiting::Said::default();
    let Some(log) = t.section("Log") else { return said };
    for l in log.lines() {
        if fresh_start(l) {
            said = crate::waiting::Said::default();
        } else if l.contains(WAITING) {
            said.told = None;
        } else if l.contains(NOTICED) {
            said.told = stamp_of(l);
        } else if l.contains(crate::cycle::SENT_BACK) || l.contains(crate::cycle::RESEAT_ASKED) {
            said.sent_back = stamp_of(l);
            said.undelivered = None;
        } else if l.contains(TELL_PENDING) {
            said.undelivered = stamp_of(l);
        } else if l.contains(TELL_UNSAYABLE) || (l.contains(TELL_DELIVERED) && delivered_through(l).is_none()) {
            // A delivery that stops short of the newest leaves its mark standing.
            said.undelivered = None;
        }
    }
    said
}

/// When this member last had a new agent put on it, off the line that says so.
pub fn started_at(t: &Task) -> Option<i64> {
    t.section("Log")?.lines().filter(|l| fresh_start(l)).last().and_then(stamp_of)
}

/// The line that marks a new agent on this row: the run's own start, or a
/// claim from any seat.
///
/// **A claim as well as the run's start** (`wsp-194`, the `cpd-333` case of
/// `wsp-171`'s third item). An agent placed by hand writes only
/// `claimed by pane …`, never `started by wsp:`, so it was ended on its
/// predecessor's told-mark the first time it read idle. Whoever put it there,
/// it is a new agent that has been told nothing.
fn fresh_start(line: &str) -> bool {
    line.contains(crate::cycle::STARTED_BY) || line.contains(CLAIMED)
}

/// The line [`crate::cmd_agent`]'s claim writes on the row, whoever claims.
const CLAIMED: &str = "claimed by pane ";

/// A `## Log` line's own date — `- <iso> …` — as seconds.
fn stamp_of(line: &str) -> Option<i64> {
    line.trim_start_matches("- ").split_whitespace().next().map(util::epoch_of).filter(|at| *at > 0)
}

/// `wsp tell <id> -`, run as its own process so the seat's own delivery path is
/// the thing that happens rather than something reimplemented here.
///
/// **A refusal is stamped, never retried.** A member whose agent has exited is
/// the case this exists for and `wsp tell` refuses it for exactly that reason;
/// the respawn is the fallback, on a later tick.
///
/// `false` when the sentence is known not to have been delivered.
pub fn tell_member(store: &Store, id: &str, text: &str) -> bool {
    let typed = type_to_seat(store, id, text, None);
    let delivered = matches!(typed, Typed::Yes | Typed::InTest);
    match typed {
        Typed::Yes => stamp(store, &format!("told {id}: it has the sentence")),
        Typed::NoRun(e) => stamp(store, &format!("tell {id}: could not run `wsp tell` ({e})")),
        Typed::No(why) => stamp(store, &format!("told {id}: not delivered — {why}")),
        // Said where it was refused; a test's tell stops short of a process.
        Typed::Unsayable | Typed::InTest => {}
    }
    delivered
}

/// What [`type_to_seat`] came to.
pub(crate) enum Typed {
    Yes,
    /// `wsp tell` could not be run.
    NoRun(String),
    /// It ran and did not deliver.
    No(String),
    /// Its prose check refused the sentence, now or on an earlier tick: the
    /// governor has it and there is nothing for the caller to say.
    Unsayable,
    InTest,
}

/// `wsp tell <to> -` with one of the run's own sentences, which may hold a
/// command's output: cleaned first, and a refusal by `wsp tell`'s prose check
/// reported once, as [`crate::cmd_task::deliver_as`] does for a send-back.
///
/// `once` names the sentence for a caller that comes back every tick: refused
/// once under it, it is not typed again.
pub(crate) fn type_to_seat(store: &Store, to: &str, text: &str, once: Option<&str>) -> Typed {
    let mark = once.map(|k| format!(" [{k}]")).unwrap_or_default();
    let (row, list) = whose_seat(store, to);
    if !mark.is_empty() {
        let log = match &row {
            Some(id) => store.find_task(id).and_then(|t| t.section("Log")),
            None => list.as_ref().and_then(|w| store.worklist(&w.id)).and_then(|w| w.section("Log")),
        };
        if log.is_some_and(|l| l.lines().any(|l| l.contains(TELL_UNSAYABLE) && l.ends_with(&mark))) {
            return Typed::Unsayable;
        }
    }
    let text = util::said_plainly(text);
    let text = text.as_ref();
    let unsayable = |why: &str| {
        // The line reads as the end of a pending send-back, which this was not.
        let owed = row.as_deref().and_then(|id| store.find_task(id)).is_some_and(|t| undelivered_reason(&t).is_some());
        let then = match &row {
            Some(id) => format!("`wsp show {id}` has the refusal; say what it needs to hear with `wsp tell {to} -`."),
            None => format!("Say what it needs to hear with `wsp tell {to} -`."),
        };
        let u = crate::cmd_task::Unsaid { to, row: row.as_deref(), list: list.as_ref(), mark: &mark, then: &then };
        crate::cmd_task::report_unsayable(store, &u, why);
        if let Some(id) = row.as_deref().filter(|_| owed) {
            note_tell_pending(store, id);
        }
        Typed::Unsayable
    };
    if cfg!(test) {
        #[cfg(test)]
        {
            // `wsp tell`'s own check of what it reads on stdin.
            let refused = util::terminal_output(text).or_else(|| {
                crate::cycle::tests::TELL_PROSE_REFUSED.with(|r| r.get()).then(|| util::TERMINAL_OUTPUT.to_string())
            });
            if let Some(why) = refused {
                return unsayable(&why);
            }
            crate::cycle::tests::MEMBER_TOLD.with(|t| t.borrow_mut().push((to.to_string(), text.to_string())));
        }
        return Typed::InTest;
    }
    let exe = match wsp_base::util::self_exe() {
        Ok(exe) => exe,
        Err(e) => return Typed::NoRun(e.to_string()),
    };
    let child = own_tell(exe.as_os_str(), to)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .spawn();
    let mut child = match child {
        Ok(c) => c,
        Err(e) => return Typed::NoRun(e.to_string()),
    };
    if let Some(mut stdin) = child.stdin.take() {
        use std::io::Write;
        let _ = writeln!(stdin, "{text}");
    }
    match child.wait_with_output() {
        Ok(o) if o.status.success() => Typed::Yes,
        Ok(o) => {
            let err = String::from_utf8_lossy(&o.stderr);
            if err.contains(util::TERMINAL_OUTPUT) {
                return unsayable(&err);
            }
            Typed::No(util::truncate(err.trim(), 120))
        }
        Err(e) => Typed::No(e.to_string()),
    }
}

/// The `wsp tell` [`type_to_seat`] runs. Its sentence is marked as wsp's own, so
/// it is signed `wsp` and not `script` or the seat whose verb ran this, and a
/// queued copy of it is known to be nobody typing (`wsp-1204`).
pub fn own_tell(exe: &std::ffi::OsStr, to: &str) -> wsp_base::calls::Command {
    let mut tell = wsp_base::calls::Command::new(exe);
    tell.args(["tell", to, "-"])
        .env(crate::cmd_task::OWN_SENTENCE, "1")
        .env_remove(crate::cmd_task::SEND_BACK_THROUGH);
    tell
}

/// The row and the list a tell to `to` is about: `to` is a row, or a seat bound
/// to one, or a verifier's seat, or a barrier check's, which has only a list.
fn whose_seat(store: &Store, to: &str) -> (Option<String>, Option<Worklist>) {
    let bound = || store.bindings().get(to).and_then(|b| b.get("task_id")?.as_str().map(str::to_string));
    let verifying = || {
        store.tasks_shared().iter()
            .filter(|t| t.body.contains("## Verification"))
            .find(|t| crate::verification::passes(t).iter().any(|p| p.pane.as_deref() == Some(to)))
            .map(|t| t.id.clone())
    };
    let row = store
        .find_task(to)
        .map(|t| t.id)
        .or_else(|| bound().filter(|id| store.find_task(id).is_some()))
        .or_else(verifying);
    let list = row.as_deref().and_then(|id| store.find_task(id)).and_then(|t| crate::cycle::list_of(store, &t));
    let list = list.or_else(|| {
        store.worklists().into_iter().find(|w| {
            w.groups().iter().any(|g| crate::barrier::running(g).is_some_and(|c| c.pane.as_deref() == Some(to)))
        })
    });
    (row, list)
}

// ---- a landed row left at doing ------------------------------------------

/// A member at `doing` whose work reached the trunk after the last time it was
/// sent back, with nobody holding it: the verifier's hold landed it while a
/// check's send-back stood (compounding-050, 2026-11-02), and `worklist next`
/// waited on a row nothing was working on. It is at review, where the landing
/// put it. The reverse of `wsp-328`'s review-but-not-landed.
fn landed_at_doing(store: &Store, w: &Worklist, at: usize, pos: &Position) {
    let held = store.claims();
    for s in pos.members.iter().filter(|s| s.settlement == worklist::Settlement::Open(Status::Doing)) {
        if held.contains_key(&s.id) || !store.panes_for_task(&s.id).is_empty() {
            continue;
        }
        let id = s.id.clone();
        let moved = store.locked(|| {
            let mut t = store.find_task(&id)?;
            if t.status() != Status::Doing {
                return None;
            }
            let sha = landed_since_sent_back(&t)?;
            t.set_status(Status::Review);
            t.log(&format!(
                "wsp: at review — the landing at {sha} came after the last send-back, and nobody holds the row at doing"
            ));
            store.save_task(&t).ok()?;
            Some(sha)
        });
        let Some(sha) = moved else { continue };
        store.git_commit(&format!("wsp: {id} landed at doing, moved to review"));
        stamp(store, &format!(
            "{} group {at}: {id} is landed at {sha} and was at doing with nothing holding it — moved to review",
            w.id
        ));
        crate::cycle::tell(store, w, &format!(
            "{id} in the {} run had landed at {sha} and was left at doing with no seat on it. wsp moved it to review; \
             its verifier reads that commit.",
            w.id
        ));
    }
}

/// The commit of a landing written below the newest send-back (or any landing,
/// where there has been none): work that reached the trunk after the row was
/// last told to go back to it.
pub(crate) fn landed_since_sent_back(t: &Task) -> Option<String> {
    let log = t.section("Log")?;
    let lines: Vec<&str> = log.lines().collect();
    let from = lines.iter().rposition(|l| l.contains(crate::cycle::SENT_BACK)).map_or(0, |i| i + 1);
    lines[from..].iter().filter_map(|l| sha_after(l, LANDED)).last()
}

// ---- a reason that did not reach its pane ----------------------------------

pub const TELL_PENDING: &str = "wsp: the sent-back reason did not reach its pane — typed when the seat reads idle";
const TELL_DELIVERED: &str = "wsp: the sent-back reason reached its pane";
/// After [`TELL_DELIVERED`]: it reaches this far down the `## Log`'s send-backs,
/// counted from the top, and those below are still owed (`wsp-1048`).
const TELL_THROUGH: &str = " up to send-back ";

/// How far down the send-backs a delivered line reaches, where not all of them.
fn delivered_through(l: &str) -> Option<usize> {
    l.split_once(TELL_DELIVERED)?.1.strip_prefix(TELL_THROUGH)?.trim().parse().ok()
}

/// The row's line for a send-back `wsp tell` refused as terminal output: the
/// governor has it, and nothing is pending.
pub const TELL_UNSAYABLE: &str = "wsp: the send-back was refused as terminal output, governor told";

/// Records that the newest send-back could not be typed to the member's pane.
pub fn note_tell_pending(store: &Store, id: &str) {
    store.locked(|| {
        let Some(mut t) = store.find_task(id) else { return };
        let _ = crate::log::note(store, &mut t, TELL_PENDING);
    });
}

/// What the send-backs still owed to the pane said, oldest first, when no
/// delivery has been recorded since.
pub fn undelivered_reason(t: &Task) -> Option<String> {
    let (owed, newest, pending) = send_backs_owed(t);
    let mut owed: Vec<String> = owed.into_iter().map(|(_, r)| r).collect();
    if pending {
        owed.extend(newest);
    }
    (!owed.is_empty()).then(|| in_order(&owed))
}

/// The reasons that did not reach the pane before the newest send-back was
/// written (`wsp-1040`): what its delivery types ahead of it.
pub(crate) fn undelivered_before_newest(t: &Task) -> Vec<String> {
    send_backs_owed(t).0.into_iter().map(|(_, r)| r).collect()
}

/// [`undelivered_before_newest`] less what a copy still held in one of the
/// row's seats' spools carries (`wsp-1063`): that copy is typed first, at the
/// seat's next idle, so carrying it again ahead of the newest would type it
/// twice — whole from the spool, then as its `## Log` line. Says too whether
/// any held copy was left out.
pub(crate) fn undelivered_before_newest_unheld(store: &Store, t: &Task) -> (Vec<String>, bool) {
    let held = store
        .panes_for_task(&t.id)
        .iter()
        .flat_map(|seat| held_send_backs(store, seat))
        .filter(|h| h.row == t.id)
        .map(|h| h.through)
        .max();
    let (owed, _, _) = send_backs_owed(t);
    let before = owed.len();
    let unheld: Vec<String> = owed.into_iter().filter(|(n, _)| held.is_none_or(|h| *n > h)).map(|(_, r)| r).collect();
    let skipped = unheld.len() < before;
    (unheld, skipped)
}

/// What is owed that a leg's order does not already say: all of
/// [`undelivered_reason`], less the newest where `carried`.
pub(crate) fn undelivered_beside(t: &Task, carried: bool) -> Option<String> {
    let (owed, newest, pending) = send_backs_owed(t);
    let mut owed: Vec<String> = owed.into_iter().map(|(_, r)| r).collect();
    if pending && !carried {
        owed.extend(newest);
    }
    (!owed.is_empty()).then(|| in_order(&owed))
}

/// [`undelivered_reason`] with how many send-backs down the `## Log` it
/// reaches, for [`note_tell_delivered`]: a newest not marked undelivered is not
/// in it (`wsp-1049`).
fn undelivered_through(t: &Task) -> Option<(String, usize)> {
    let reason = undelivered_reason(t)?;
    let (_, _, pending) = send_backs_owed(t);
    Some((reason, send_backs(t) - usize::from(!pending)))
}

/// Several reasons as the one sentence a pane is typed, so they arrive together
/// and in order, or not at all.
pub(crate) fn in_order(reasons: &[String]) -> String {
    reasons.join("; then: ")
}

/// The row's `## Log` read for delivery: the superseded reasons still owed, the
/// newest `sent back:` one, and whether that one is marked undelivered. A
/// review ends the round, and nothing from before it is owed. Each owed reason
/// comes with its place among the send-backs, counted from 1.
fn send_backs_owed(t: &Task) -> (Vec<(usize, String)>, Option<String>, bool) {
    // Each owed reason with its place among the send-backs, for [`TELL_THROUGH`].
    let (mut owed, mut newest, mut pending) = (Vec::new(), None, false);
    let mut nth = 0;
    let log = t.section("Log").unwrap_or_default();
    for l in log.lines() {
        let said = l.trim().strip_prefix("- ").and_then(|r| r.split_once(' ')).map_or("", |(_, said)| said);
        if let Some(rest) = l.split(crate::cycle::SENT_BACK).nth(1) {
            if pending {
                owed.extend(newest.take().map(|r| (nth, r)));
            }
            nth += 1;
            newest = Some(rest.trim().to_string());
            pending = false;
        } else if l.contains(TELL_PENDING) {
            pending = true;
        } else if l.contains(TELL_DELIVERED) || l.contains(TELL_UNSAYABLE) || said.starts_with("review:") || said == "→ review" {
            let through = delivered_through(l).unwrap_or(nth);
            owed.retain(|(n, _)| *n > through);
            pending &= nth > through;
        }
    }
    (owed, newest, pending)
}

/// How many send-backs the row's `## Log` holds.
pub(crate) fn send_backs(t: &Task) -> usize {
    t.section("Log").unwrap_or_default().lines().filter(|l| l.contains(crate::cycle::SENT_BACK)).count()
}

/// The row as its `## Log` stood before the send-back after the `n`th.
pub(crate) fn as_of_send_back(t: &Task, n: usize) -> Task {
    let log = t.section("Log").unwrap_or_default();
    let mut seen = 0;
    let kept: Vec<&str> = log
        .lines()
        .take_while(|l| {
            seen += usize::from(l.contains(crate::cycle::SENT_BACK));
            seen <= n
        })
        .collect();
    let mut cut = t.clone();
    crate::model::set_section_in(&mut cut.body, "Log", &kept.join("\n"));
    cut
}

/// Records that what was owed to the member's pane has been typed to it: all of
/// it, or only as far as the `through`th send-back where the row has one that
/// what was typed does not carry (`wsp-1048`).
pub(crate) fn note_tell_delivered(store: &Store, id: &str, through: Option<usize>) {
    store.locked(|| {
        let Some(mut t) = store.find_task(id) else { return };
        let line = match through.filter(|n| *n < send_backs(&t)) {
            Some(n) => format!("{TELL_DELIVERED}{TELL_THROUGH}{n}"),
            None => TELL_DELIVERED.to_string(),
        };
        let _ = crate::log::note(store, &mut t, &line);
    });
}

/// A send-back `wsp tell` holds for `seat`, in its spool or as a queued order:
/// the sentence, and how far down the row's send-backs it reaches. Kept as a
/// number because the row's `## Log` is not worded as the sentence typed
/// (`wsp-1056`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeldSendBack {
    pub row: String,
    pub said: String,
    pub through: usize,
    /// The order carrying it, where the orders machine holds it and the spool
    /// does not (`wsp-1059`).
    pub order: Option<String>,
}

/// The watch record [`HeldSendBack`]s are kept in, one per seat.
const HELD_SEND_BACK: &str = "held-sendback:";

/// Records that `seat` holds `said`, which carries `row`'s send-backs as far as
/// the `through`th. Written before the spool's copy, so whatever types that
/// finds it. The same sentence held again keeps the furthest reach.
pub fn note_held_send_back(store: &Store, seat: &str, row: &str, said: &str, through: usize) {
    keep_held_send_back(store, seat, row, said, through, None);
}

/// [`note_held_send_back`] where `order` carries the sentence (`wsp-1059`).
/// Whichever holds it last is on record: a spool's copy of a sentence an order
/// carried before is not dropped with that order.
pub fn note_ordered_send_back(store: &Store, seat: &str, row: &str, said: &str, through: usize, order: &str) {
    keep_held_send_back(store, seat, row, said, through, Some(order));
}

fn keep_held_send_back(store: &Store, seat: &str, row: &str, said: &str, through: usize, order: Option<&str>) {
    let said = said.trim_end();
    store.update_watch(&format!("{HELD_SEND_BACK}{seat}"), |rec| {
        let mut held = held_send_backs_of(rec);
        let order = order.map(str::to_string);
        match held.iter_mut().find(|h| h.row == row && h.said == said) {
            Some(h) => {
                h.through = h.through.max(through);
                h.order = order;
            }
            None => held.push(HeldSendBack { row: row.into(), said: said.into(), through, order }),
        }
        keep_held_send_backs(rec, &held);
    });
}

/// What the row's seats still hold of its send-backs, none yet typed to the
/// pane: the sentences a seat reads at its next idle, oldest first. A member
/// that submits before reading them has not answered the send-back, so
/// `wsp review` refuses it with these in hand.
pub fn queued_send_backs(store: &Store, row: &str) -> Vec<String> {
    let mut said: Vec<String> = Vec::new();
    for seat in store.panes_for_task(row) {
        for h in held_send_backs(store, &seat).into_iter().filter(|h| h.row == row) {
            if !said.contains(&h.said) {
                said.push(h.said);
            }
        }
    }
    said
}

/// The seats holding a send-back.
pub fn seats_holding_send_backs(store: &Store) -> Vec<String> {
    store.watch_keys(HELD_SEND_BACK).iter().map(|k| k[HELD_SEND_BACK.len()..].to_string()).collect()
}

/// The send-backs `seat` holds, oldest first.
pub fn held_send_backs(store: &Store, seat: &str) -> Vec<HeldSendBack> {
    store.watch(&format!("{HELD_SEND_BACK}{seat}")).map(|rec| held_send_backs_of(&rec)).unwrap_or_default()
}

fn held_send_backs_of(rec: &serde_json::Value) -> Vec<HeldSendBack> {
    let read = |h: &serde_json::Value| {
        Some(HeldSendBack {
            row: h["row"].as_str()?.to_string(),
            said: h["said"].as_str()?.to_string(),
            through: usize::try_from(h["through"].as_u64()?).ok()?,
            order: h["order"].as_str().map(str::to_string),
        })
    };
    rec["held"].as_array().map(|a| a.iter().filter_map(read).collect()).unwrap_or_default()
}

fn keep_held_send_backs(rec: &mut serde_json::Value, held: &[HeldSendBack]) {
    let held: Vec<_> = held
        .iter()
        .map(|h| serde_json::json!({ "row": h.row, "said": h.said, "through": h.through, "order": h.order }))
        .collect();
    *rec = serde_json::json!({ "held": held });
}

/// `seat` has been typed `said`, from its spool or past it: where that is a
/// send-back it held, delivered as far down the row's send-backs as it reaches.
pub fn held_send_back_typed(store: &Store, seat: &str, said: &str) {
    let said = said.trim_end();
    if !held_send_backs(store, seat).iter().any(|h| h.said == said) {
        return;
    }
    store.locked(|| {
        let key = format!("{HELD_SEND_BACK}{seat}");
        let (typed, left) = store.update_watch(&key, |rec| {
            let (typed, kept): (Vec<_>, Vec<_>) = held_send_backs_of(rec).into_iter().partition(|h| h.said == said);
            keep_held_send_backs(rec, &kept);
            (typed, kept.len())
        });
        if left == 0 {
            store.clear_watch(&key);
        }
        for h in typed {
            note_tell_delivered(store, &h.row, Some(h.through));
        }
    });
}

/// `seat` ended with its spool unread: those stay owed on their rows, and
/// nothing is left to type them from here. Returns what there was. One an order
/// carries is the orders' to settle ([`crate::repair::drop_ordered_send_back`]).
pub fn forget_held_send_backs(store: &Store, seat: &str) -> Vec<HeldSendBack> {
    drop_held_send_backs(store, seat, |h| h.order.is_none())
}

/// The order `order` will not type its send-back to `seat`: it stays owed on
/// its row, and nothing is left to type it from here.
pub fn drop_ordered_send_back(store: &Store, seat: &str, order: &str) {
    drop_held_send_backs(store, seat, |h| h.order.as_deref() == Some(order));
}

/// Takes the records `gone` names off `seat`, and returns them.
fn drop_held_send_backs(store: &Store, seat: &str, gone: impl Fn(&HeldSendBack) -> bool) -> Vec<HeldSendBack> {
    if !held_send_backs(store, seat).iter().any(&gone) {
        return Vec::new();
    }
    store.locked(|| {
        let key = format!("{HELD_SEND_BACK}{seat}");
        let (dropped, left) = store.update_watch(&key, |rec| {
            let (dropped, kept): (Vec<_>, Vec<_>) = held_send_backs_of(rec).into_iter().partition(&gone);
            keep_held_send_backs(rec, &kept);
            (dropped, kept.len())
        });
        if left == 0 {
            store.clear_watch(&key);
        }
        dropped
    })
}

/// Marks `row` owed for a send-back [`crate::cmd_task::deliver_reason`] was
/// told is held, unless the log already has it delivered, the spool having
/// typed it since: one lock with [`held_send_back_typed`], so the mark is never
/// written after the delivery.
pub(crate) fn note_tell_held(store: &Store, row: &str, through: usize) {
    store.locked(|| {
        let Some(t) = store.find_task(row) else { return };
        let mut nth = 0;
        let typed = t.section("Log").unwrap_or_default().lines().any(|l| {
            nth += usize::from(l.contains(crate::cycle::SENT_BACK));
            l.contains(TELL_DELIVERED) && nth >= through && delivered_through(l).unwrap_or(nth) >= through
        });
        if !typed {
            note_tell_pending(store, row);
        }
    });
}

/// Held by `wsp spawn` from before it puts a new seat on a row until that
/// seat's first order is recorded (`wsp-1043`): the order carries what is owed,
/// so neither the idle retry nor [`crate::cmd_task::deliver_reason`]
/// (`wsp-1044`) types the row's seat anything meanwhile. A lock on a file, so a
/// spawn that dies lets go of it.
pub fn hold_for_first_order(store: &Store, id: &str) -> Option<std::fs::File> {
    let path = first_order_lock(store, id);
    std::fs::create_dir_all(path.parent()?).ok()?;
    let file = std::fs::OpenOptions::new().create(true).append(true).open(path).ok()?;
    file.lock_shared().ok()?;
    Some(file)
}

/// Whether a spawn holds [`hold_for_first_order`] on this row.
pub fn first_order_pending(store: &Store, id: &str) -> bool {
    std::fs::File::open(first_order_lock(store, id))
        .is_ok_and(|f| matches!(f.try_lock(), Err(std::fs::TryLockError::WouldBlock)))
}

fn first_order_lock(store: &Store, id: &str) -> std::path::PathBuf {
    store.state.join("first-order").join(format!("{id}.lock"))
}

/// Whether the send-back `order` carries may be typed past it: the order is
/// cancelled here, or will never type it. `false` while it may yet, and while
/// nobody can be asked. The held record is left for the typing to settle.
fn take_back_order(store: &Store, order: &str, waited: Option<i64>) -> bool {
    let id = wsp_store_contract::OrderId(order.to_string());
    let Ok(found) = crate::orders::order(store, &id) else { return false };
    match past_order(found.map(|o| o.state), waited) {
        PastOrder::Wait => false,
        PastOrder::Type => true,
        PastOrder::Cancel => crate::orders::cancel(store, &id, &crate::orders::principal("wsp")).is_ok(),
    }
}

/// [`take_back_order`]'s answer, pure.
#[derive(Debug, PartialEq, Eq)]
enum PastOrder {
    Wait,
    Type,
    Cancel,
}

fn past_order(state: Option<wsp_store_contract::OrderState>, waited: Option<i64>) -> PastOrder {
    use wsp_store_contract::OrderState as S;
    match state {
        Some(S::Failed | S::Cancelled) | None => PastOrder::Type,
        Some(S::Queued) if waited.is_none_or(|w| w >= TELL_RETRY_FOR) => PastOrder::Cancel,
        // Delivered since: the daemon's pass of the held records says so.
        Some(S::Queued | S::Typed | S::Delivered | S::Acknowledged | S::Done) => PastOrder::Wait,
    }
}

/// Every row at `doing` whose send-back did not reach its pane, typed to the
/// pane once its seat reads idle at a prompt nobody is answering.
fn retry_undelivered_tells(store: &Store, seats: &dyn Seats) {
    let mut asks = None;
    for t in store.tasks_shared().iter().filter(|t| t.status() == Status::Doing) {
        if undelivered_reason(t).is_none() {
            continue;
        }
        let Some(seat) = store.panes_for_task(&t.id).into_iter().next() else { continue };
        if first_order_pending(store, &t.id) || seats.state(&seat) != Some(State::Idle) {
            continue;
        }
        // Read after that look: a first order may have been recorded since
        // this pass read the rows.
        let Some((reason, through)) = store.find_task(&t.id).as_ref().and_then(undelivered_through) else { continue };
        let asks = asks.get_or_insert_with(|| crate::waiting::Asks::read(store));
        if crate::waiting::reading(Some(State::Idle), asks, &seats.shells(&[&seat]), &seat, &t.id).is_some() {
            continue;
        }
        // `--anyway`, because this pass has read the seat idle with nobody
        // waiting on it — the look `wsp tell` asks for before it types at a seat
        // that cannot vouch for itself (`wsp-658`).
        // What the seat's spool holds says more than the log's wording of it
        // (a verdict whole), so that is typed first, as it is held.
        let held = held_send_backs(store, &seat).into_iter().find(|h| h.row == t.id);
        // **A queued order is the delivery worker's to type** (`wsp-1059`):
        // typed past it here it would arrive twice. One still untyped
        // [`TELL_RETRY_FOR`] after the send-back, with the seat reading idle,
        // is cancelled and typed this way instead.
        if let Some(order) = held.as_ref().and_then(|h| h.order.as_deref()) {
            if !take_back_order(store, order, sent_back_age(t)) {
                continue;
            }
        }
        let (line, through) = match &held {
            Some(h) => (h.said.clone(), h.through),
            None => (format!("wsp sent {} back: {reason}", t.id), through),
        };
        let told = crate::cmd_task::deliver_insisting(store, &t.id, &line, through);
        // **A pending delivery is asked again, not counted as a refusal**
        // (`wsp-469`): the backend's "still pending after 30s, asked again next
        // tick under the same id" is a seat busy past the wait, not a seat that
        // refused. It keeps the mark, types nothing new, and is asked again at
        // the next idle tick for [`TELL_RETRY_FOR`] after the send-back; past
        // that it is read as the refusal it has become.
        let waited = sent_back_age(t);
        if told == crate::cmd_task::Told::Pending && waited.is_some_and(|w| w < TELL_RETRY_FOR) {
            stamp(store, &format!(
                "{}: the send-back to {seat} is still pending in its backend — asked again next tick ({}s since it was sent back)",
                t.id, waited.unwrap_or(0)
            ));
            continue;
        }
        // Said to the governor where it was refused; a fresh seat would not help.
        if told == crate::cmd_task::Told::Unsayable {
            continue;
        }
        // The seat went since this pass read it: the send-back stays owed to
        // the next one (`wsp-1053`), and there is nothing to end.
        if told == crate::cmd_task::Told::NoPane {
            continue;
        }
        // In the seat's spool, and owed until typed (`wsp-1056`).
        if told == crate::cmd_task::Told::Held {
            continue;
        }
        if told == crate::cmd_task::Told::Yes {
            match held {
                // Recorded already where `wsp tell` dropped the spool's copy.
                Some(h) => held_send_back_typed(store, &seat, &h.said),
                None => note_tell_delivered(store, &t.id, Some(through)),
            }
            stamp(store, &format!("{}: the send-back that did not reach {seat} was typed to it, now it reads idle", t.id));
        } else {
            // **An idle seat that has now refused the send-back twice is not
            // retried a third time** (`compounding-285`): retro-1's 207 and 215
            // sat idle at review, refused six tells over 42 minutes, and held
            // a place in the seat cap the whole while. The row is owed work, so
            // the seat is ended and the run starts it on a fresh one, whose
            // first order carries the reason ([`crate::cycle::sent_back_order`]):
            // the same move as a row "sent back and nobody is on it".
            stamp(store, &format!(
                "{}: the send-back did not reach {seat} after a retry and it reads idle — ending it, and the run starts the row again on a fresh seat",
                t.id
            ));
            crate::cycle::despawn(store, &t.id);
        }
    }
}

/// How long a send-back whose delivery is pending in the backend is asked about
/// again at each idle tick (`wsp-469`): the compound backend's own window for one
/// tell (`DELIVER_PENDING_FOR`), and `cmd_message`'s `HELD_RETRY_FOR` for an answer.
const TELL_RETRY_FOR: i64 = 900;

/// Seconds since the row's newest send-back line.
fn sent_back_age(t: &Task) -> Option<i64> {
    let log = t.section("Log")?;
    let at = log.lines().filter(|l| l.contains(crate::cycle::SENT_BACK)).last().and_then(stamp_of)?;
    Some((util::epoch_secs() - at).max(0))
}

// ---- a landing nobody recorded -------------------------------------------

/// A member whose work is on the trunk and whose row says nothing about it.
///
/// tokenhub-022, 2026-10-04: an agent fast-forwarded the trunk itself, `wsp
/// land` was never run, and `worklist next` read the member as unread — the
/// branch level with the trunk and no record anywhere of how it got there.
///
/// **`wsp land` now writes [`LANDED`], and this is what that record buys.** The
/// absence of the line is the signal, and it is safe to act on because
/// [`worklist::Standing::finished`] has already settled the underlying question:
/// a member at `review` or `done` whose branch holds nothing the trunk has not
/// got has landed, whichever route it took. This writes down what that reading
/// concluded, so the re-verify in [`crate::cycle::open_verifier`] has a commit
/// to key on that is not `updated`, and so a person reading the row can see it.
fn unrecorded_landing(store: &Store, w: &Worklist, at: usize, pos: &Position) {
    for s in pos.members.iter().filter(|s| s.finished()) {
        if !matches!(s.settlement, worklist::Settlement::Review | worklist::Settlement::Closed) {
            continue;
        }
        let Some(t) = store.find_task(&s.id) else { continue };
        if landed(&t).is_some() {
            continue;
        }
        let Some((sha, trunk)) = worklist::landed_at_of(store, &s.id) else { continue };
        let id = t.id.clone();
        let wrote = store.locked(|| {
            let Some(mut t) = store.find_task(&id) else { return false };
            if landed(&t).is_some() {
                return false;
            }
            t.log(&format!(
                "{LANDED} {sha} on {trunk} — recorded by wsp: the branch reached the trunk without \
                 `wsp land` saying so"
            ));
            t.touch();
            store.save_task(&t).is_ok()
        });
        if !wrote {
            continue;
        }
        store.git_commit(&format!("wsp: recorded a landing of {id}"));
        stamp(store, &format!(
            "{} group {at}: {id} is on {trunk} at {sha} and no land was recorded — recording it, and the verifier starts on it",
            w.id
        ));
        crate::cycle::tell(store, w, &format!(
            "{id} in the {} run reached {trunk} at {sha} without `wsp land` recording it. wsp recorded \
             the landing, so its verifier reads that commit.",
            w.id
        ));
    }
}

/// The commit this row's own `## Log` records as the work it is about, newest
/// first — the key a re-verify is compared against.
///
/// **Reads [`LANDED`] and [`READING`] both**, which is one reader for two rows:
/// a member records the commit it landed and a verifier records the commit it
/// was asked to read, and the comparison is between them. A reader that only
/// knew the first would fall through to `updated` for every verifier and
/// reinstate the defect `wsp-136` item 1 is about, silently, on the one row
/// where it matters most.
///
/// **`updated` cannot be this key, and the reason is `wsp-136` item 1.** Any
/// write moves it: a governor's `wsp note`, a `wsp mv`, an unrelated edit to
/// the overview. Keying a re-verify on it started a fresh verifier — a whole
/// agent, a whole read of the tree — on code that had not changed, every time
/// somebody said anything about the row.
pub fn landed(t: &Task) -> Option<String> {
    newest_commit(t, &[LANDED, READING])
}

/// Whether the member's newest submission said it lands no commit: its last
/// [`NOTHING_TO_LAND`] line is newer than its last [`READY`] one (`wsp-777`).
///
/// **A `wsp: landed` line does not undo it.** The sweep once recorded a branch
/// cut at the tip and never committed on, so wsp-771's row carried a landed line
/// at the trunk's own commit after it had said it had nothing, and rows written
/// then still do. A commit the member really landed is placed by the reflog,
/// which is asked first.
pub(crate) fn landed_nothing(t: &Task) -> bool {
    let Some(log) = t.section("Log") else { return false };
    let newest = log.lines().filter(|l| l.contains(NOTHING_TO_LAND) || sha_after(l, READY).is_some()).last();
    newest.is_some_and(|l| l.contains(NOTHING_TO_LAND))
}

/// The commit of the member's newest `wsp: landed` line (wsp-468: what a shared
/// row's landing object names).
pub fn landed_line(t: &Task) -> Option<String> {
    commits_of(t, LANDED).pop()
}

/// The commit the member's newest ready line names, unless a landed line for
/// that same commit has since put it on the trunk. `None` for a row that was
/// never reviewed ready, and for one that has landed.
pub fn ready(t: &Task) -> Option<String> {
    let sha = newest_commit(t, &[READY])?;
    // A landing of the same commit puts it on the trunk; a landing of any other
    // one, written after the ready line, is a rebased land of the same work.
    let on_trunk = commits_of(t, LANDED).into_iter().any(|l| crate::verification::same_commit(&l, &sha));
    let newest = newest_commit(t, &[LANDED, READY])?;
    (!on_trunk && crate::verification::same_commit(&newest, &sha)).then_some(sha)
}

/// The commit the member's newest ready line names, landed or not.
pub fn submitted(t: &Task) -> Option<String> {
    newest_commit(t, &[READY])
}

/// "The member's commit": the newest of its landed, ready and reading lines.
/// What a verifier reads and what the checks run at, whichever route the row
/// is on.
pub fn commit_of(t: &Task) -> Option<String> {
    newest_commit(t, &[LANDED, READY, READING])
}

fn commits_of(t: &Task, marker: &str) -> Vec<String> {
    let Some(log) = t.section("Log") else { return Vec::new() };
    log.lines().filter_map(|l| sha_after(l, marker)).collect()
}

fn newest_commit(t: &Task, markers: &[&str]) -> Option<String> {
    t.section("Log")?
        .lines()
        .filter_map(|l| markers.iter().find_map(|m| sha_after(l, m)))
        .last()
}

fn sha_after(line: &str, marker: &str) -> Option<String> {
    if !line.contains(marker) {
        return None;
    }
    let after = line.split(marker).nth(1)?.trim();
    let sha = after.split_whitespace().next()?;
    (sha.len() >= 7 && sha.chars().all(|c| c.is_ascii_hexdigit())).then(|| sha.to_string())
}

// ---- a member `advance` skipped ------------------------------------------

/// Tell the seat about every member of the current group that is settled and
/// got nothing started for it.
///
/// `wsp-142`: the member went to `review`, `advance` ran, spawned no verifier
/// and **said nothing**, so `worklist next` read `somewhere it did not record`
/// and the governor went looking for the cause in the wrong record. The stall
/// was real; the silence was the defect.
///
/// **The log line is not written here.** [`crate::cycle::step`] already stamps
/// it — `unlanded`, with the same reading and the same clock — and a second
/// writer for one fact doubles a line per member per minute in the file a
/// governor reads to find out what the run is doing. That was a finding on
/// `wsp-167` and it is right: the log half of this repair existed before it,
/// and only the **seat** half is new. The barrier's own no-op below has no such
/// twin in `step`, so it does log.
///
/// **Told once per reason, and the reason is on the member's row.** A governor
/// told "it has not landed" ten minutes ago and told nothing since has learned
/// that something changed; a governor told the same sentence every minute has
/// learned nothing and paid a context read for it.
///
/// **Said once per reason, in the log and to the seat alike** (`wsp-338`).
/// This was stamped every pass, on the reading that a member still waiting has
/// not become less waiting. On retro-8 that was compound-react-040 written twice
/// a minute for eight minutes, its seat long released, each line ordering a seat
/// that did not exist to commit and review again — and the second line (here)
/// said `done` where the first said `review`. `cycle::step` now writes its one
/// line when the reason changes, this writes none, and a member nothing holds
/// is not told at all: the seat hears what is owed instead.
fn skipped(store: &Store, w: &Worklist, at: usize, pos: &Position) {
    let tasks = store.tasks_shared();
    for s in pos.members.iter().filter(|s| s.without_a_verifier()) {
        if let Some(by) = crate::lands::said(store, &s.id) {
            waiting_for_merge(store, w, s, &by, crate::cycle::verified(&tasks, &s.id));
            continue;
        }
        let note = s.note();
        let why = if note.is_empty() { "its branch is not on the trunk".to_string() } else { note };
        let said = format!("{WHY_NOT} {} is at {} and not on the trunk: {why}.", s.id, s.settlement.word());
        if !said_once_per_reason(store, &s.id, &format!("{WHY_NOT} {} is at ", s.id), &said) {
            continue;
        }
        // `wsp-338`: a member whose seat was released, or is gone, has nobody
        // to tell. `wsp tell` refuses it ("nothing holds"), and ordering it to
        // commit and review again is an order to nobody. Said once to the seat,
        // with what is owed instead.
        if store.panes_for_task(&s.id).is_empty() {
            crate::cycle::tell_logged(store, w, &format!(
                "{} in the {} run is at {} with nothing started for it — {why} — and nothing holds it: its seat \
                 was released or is gone, so nobody is told to land it. If nothing changes in {} min, wsp lands it \
                 itself when the rebase is clean and flags the person when it is not; or `wsp reopen {} \"what is owed\"` \
                 starts a seat on it now.",
                s.id,
                w.id,
                s.settlement.word(),
                LAND_GRACE / 60,
                s.id
            ));
            continue;
        }
        crate::cycle::tell_logged(store, w, &format!(
            "{} in the {} run is at {} with nothing started for it — {why}, so no verifier can run \
             on it. {} wsp has told it so.",
            s.id,
            w.id,
            s.settlement.word(),
            Flow::Verified.owes(&s.id)
        ));
        // `wsp-226`: the seat alone was told, and by its order a governor
        // does not relay — so a member that ran `wsp review` without
        // `wsp land` sat at its prompt while the run stood behind it. The
        // member is the one who can act, and it is still claimed; one
        // marker keys both, so it hears this as often as the seat does.
        tell_member(store, &s.id, &format!(
            "wsp: {} is at {} but not on the trunk — {why} — so no verifier can start and the {} run \
             waits on you. {} Never `wsp land` it or land by hand; if `wsp submit` is refused, `wsp ask` about it. \
             If nothing has been recorded {} min from now and this seat is idle or gone, wsp lands \
             it for you when the rebase is clean, and flags the person when it is not.",
            s.id,
            s.settlement.word(),
            w.id,
            Flow::Verified.owes(&s.id),
            LAND_GRACE / 60
        ));
    }
    // The barrier's own no-op, one level up and the same silence: every member
    // settled, the run did not move, and nothing said which verdict was
    // missing. The list rather than the count, because the count is the
    // question a reader has.
    if pos.at_barrier() {
        // A verifier that blocked is a verdict somebody owes an answer to, and
        // is said as that: *no verdict* over a block is what hid two of them.
        let (blocked, waiting): (Vec<&str>, Vec<&str>) = pos
            .members
            .iter()
            .filter(|s| !crate::cycle::verified(&tasks, &s.id))
            .map(|s| s.id.as_str())
            .partition(|m| crate::cycle::blocked_verifier(&tasks, m).is_some());
        if !waiting.is_empty() {
            stamp(store, &format!(
                "{} group {at}: every member has landed and the barrier still waits on {} — no verifier has recorded a verdict.",
                w.id,
                waiting.join(" ")
            ));
        }
        for m in blocked {
            let Some(v) = crate::cycle::blocked_verifier(&tasks, m) else { continue };
            let read = v.read.as_deref().map(|r| format!(" at {r}")).unwrap_or_default();
            // `wsp-334`: a block the member has answered — landed again, back
            // at review — is owed a fresh verifier, which the step opens. It is
            // not "unanswered", and the governor is not told it is.
            if tasks.iter().find(|t| t.id == m).is_some_and(|t| crate::cycle::answered_block(store, t)) {
                stamp(store, &format!(
                    "{} group {at}: the barrier waits on {m} — its verifier blocked{read}, {m} has answered it (landed again and \
                     returned to review), and a fresh verifier is owed on the new commit.",
                    w.id,
                ));
                continue;
            }
            stamp(store, &format!(
                "{} group {at}: the barrier still waits on {m} — its verifier blocked{read}: sent back or answered? \
                 `wsp show {m}` has the verdict under ## Verification.",
                w.id,
            ));
            // `wsp-212`: said only to `cycle.log`, this stood a run still with
            // its governor waiting to be told something needed it. Once per
            // verdict, keyed by the instant it was recorded.
            let decided = v.decided.as_deref().unwrap_or(v.at.as_str());
            let said = format!("{WHY_NOT} its verifier blocked{read} ({decided}) and nothing has answered it.");
            if told_of_verdict(store, m, &said) {
                crate::cycle::tell(store, w, &format!(
                    "The {} run's barrier waits on {m}: its verifier blocked{read}, and {m} is at {} with nothing \
                     coming to change that verdict — no new landing, and no return to review since it was sent \
                     back. Send it back (`wsp reopen {m}`) or answer the verdict; `wsp show {m}` has it under \
                     ## Verification.",
                    w.id,
                    store.find_task(m).map(|t| t.status().as_str().to_string()).unwrap_or_default(),
                ));
            }
        }
    }
}

// ---- a member the barrier waits on and this run will not start -----------

/// The marker on such a member's `## Log` for what `cycle.log` and the
/// person were last told about the run waiting on it. The list and group follow
/// it: a row cut or moved to another place is a new wait there.
const PARKED_WAIT: &str = "wsp: the run waits on this parked row:";

/// The headline of the person's item about a member of `list` that is parked,
/// unparked and still claimed, or claimed by another list's run, and what finds
/// it again once the wait is over.
fn parked_headline(row: &str, list: &str) -> String {
    format!("the {list} run waits on {row} and will not start it")
}

/// A row parked while somebody held it and moved back to `todo` with the claim
/// still held (`wsp park` releases nothing). The run starts a `todo` row only
/// when nobody claims it. A claim or a start since the park is a new holder.
fn unparked_but_claimed(store: &Store, id: &str, claims: &std::collections::BTreeMap<String, serde_json::Value>) -> bool {
    let Some(t) = store.find_task(id).filter(|t| t.status() == Status::Todo && claims.contains_key(&t.id)) else {
        return false;
    };
    let log = t.section("Log").unwrap_or_default();
    let last = log.lines().map(|l| undated(l.trim())).filter(|l| l.starts_with("parked: ") || fresh_start(l)).last();
    last.is_some_and(|l| l.starts_with("parked: "))
}

/// The other list whose run started `id` and whose claim stands on it at
/// `doing` (`wsp-946`: `wsp worklist add --also` keeps a row in two lists).
/// A claim made by hand since that start is not the other list's; one by the
/// seat that start put there is, with no new start line (`wsp-959`). At `review`
/// the run reads the row as its own member and says what it is owed.
fn claimed_elsewhere(store: &Store, id: &str, list: &str, claims: &std::collections::BTreeMap<String, serde_json::Value>) -> Option<String> {
    let t = store.find_task(id).filter(|t| t.status() == Status::Doing && claims.contains_key(&t.id))?;
    let log = t.section("Log").unwrap_or_default();
    let owned = crate::cycle::OWNED;
    // The pane of the newest claim, the one the standing start put there, and
    // the list that start was for.
    let (mut seat, mut started, mut by) = (None, None, None);
    for line in log.lines().map(|l| undated(l.trim())) {
        if let Some(rest) = line.strip_prefix(owned) {
            (started, by) = (seat, rest.split_whitespace().next());
        } else if fresh_start(line) {
            seat = line.strip_prefix(CLAIMED).and_then(|r| r.split([' ', ',']).next());
            if seat.is_none() || seat != started {
                (started, by) = (None, None);
            }
        }
    }
    by.filter(|by| *by != list).map(str::to_string)
}

/// A member that has left group `at` ends its wait there, answered or not:
/// added back, it is said again (`wsp-959`). Written only while the wait is the
/// newest thing [`said_once_per_reason`] would read, so once per departure.
/// A start or a claim since is a new wait already, and nothing is written over
/// it: the run and the room read a start in flight off the log's last line.
fn forget_parked(store: &Store, list: &str, at: usize, pos: &Position) {
    use crate::message::Party;
    let place = format!("{PARKED_WAIT} {list} group {at}:");
    let gone = format!("{place} no longer in the group");
    for m in store.messages().into_values().filter(|m| m.from == Party::wsp()) {
        let Some(row) = m.about.task() else { continue };
        if m.title() != parked_headline(row, list) || pos.members.iter().any(|s| s.id == row) {
            continue;
        }
        // Read and written under one lock, so no start lands between the two.
        store.locked(|| {
            let Some(mut t) = store.find_task(row) else { return };
            let log = t.section("Log").unwrap_or_default();
            let newest = log.lines().map(|l| undated(l.trim())).filter(|l| l.starts_with(&place) || a_new_wait(l)).last();
            if newest.is_some_and(|l| l.starts_with(&place) && l != gone) {
                let _ = crate::log::note(store, &mut t, &gone);
            }
        });
    }
}

/// Close the open items about this run's waiting members that `over` names.
fn lapse_parked(store: &Store, list: &str, why: &str, over: impl Fn(&str) -> bool) {
    use crate::message::{self, Party};
    for m in store.messages().into_values().filter(|m| m.is_open() && m.from == Party::wsp()) {
        let Some(row) = m.about.task() else { continue };
        if m.title() == parked_headline(row, list) && over(row) {
            let _ = message::lapse(store, &m.id, &Party::lapsed(), why);
        }
    }
}

/// Say, and ask the person about, a member of the current group that this run
/// will not start: parked (`wsp-851`: cr-events-3 waited 116 min on one whose
/// prerequisite had landed, and `cycle.log` said nothing), or at work for
/// another list.
///
/// A member whose `after:` rows have all landed is said at once. One with no
/// landed prerequisite is said once nothing else holds the group: every other
/// member is parked too, or finished and verified. The row is not unparked
/// here — a park is somebody's decision, and the person is given the verb.
///
/// A member unparked while its claim stands is not started either, and is said
/// at once with the verb that ends the claim ([`unparked_but_claimed`]): nothing
/// here ends a seat, so none is started beside one.
///
/// A member another list's run claimed ([`claimed_elsewhere`]) is said once
/// nothing else holds the group, naming that list and the cut.
///
/// Once per reason and group, in `cycle.log` and to the person alike; a changed
/// reason replaces the item, and a member the run no longer waits on this way
/// has its item closed; one that left the group and came back is a new wait
/// ([`forget_parked`]). The item is a question for the person, so it is in `wsp yours` and
/// holds the group's barrier while it is open.
fn parked_members(store: &Store, w: &Worklist, at: usize, pos: &Position) {
    use crate::message::{self, About, Kind, Message, Party, Waiting};
    let parked = |s: &worklist::Standing| s.settlement == worklist::Settlement::Open(Status::Parked);
    let claims = store.claims();
    let stranded = |s: &worklist::Standing| unparked_but_claimed(store, &s.id, &claims);
    let elsewhere = |s: &worklist::Standing| claimed_elsewhere(store, &s.id, &w.id, &claims);
    let waits = |s: &worklist::Standing| parked(s) || stranded(s) || elsewhere(s).is_some();
    lapse_parked(store, &w.id, "the run no longer waits on it this way", |row| {
        !pos.members.iter().any(|s| s.id == row && waits(s))
    });
    forget_parked(store, &w.id, at, pos);
    let tasks = store.tasks_shared();
    let only_waiting = pos.members.iter().all(|s| waits(s) || (s.finished() && crate::cycle::verified(&tasks, &s.id)));
    let mut repos = None;
    for s in pos.members.iter().filter(|s| waits(s)) {
        let stranded = stranded(s);
        let elsewhere = elsewhere(s);
        let Some(t) = store.find_task(&s.id) else { continue };
        let (done, owed): (Vec<&str>, Vec<&str>) =
            t.after.iter().map(String::as_str).partition(|o| crate::after::landed(store, &mut repos, o));
        let due = parked(s) && !done.is_empty() && owed.is_empty();
        if !stranded && !due && !only_waiting {
            continue;
        }
        let prerequisite = if due {
            format!("its prerequisite {} has landed", done.join(" "))
        } else if !owed.is_empty() {
            format!("its prerequisite {} has not landed", owed.join(" "))
        } else {
            "it names no prerequisite".to_string()
        };
        let log = t.section("Log").unwrap_or_default();
        let reason = log.lines().filter_map(|l| undated(l.trim()).strip_prefix("parked: ")).last();
        let why = match reason {
            Some(r) => format!("{prerequisite}; parked: \"{}\"", util::truncate(r, 200)),
            None => prerequisite,
        };
        let (state, why) = match &elsewhere {
            Some(by) => ("claimed by another list", format!("the {by} run started it and holds the claim")),
            None if stranded => ("unparked but still claimed", "the run starts a todo row only when nobody claims it".to_string()),
            None => ("parked", why),
        };
        let place = format!("{PARKED_WAIT} {} group {at}:", w.id);
        if !said_once_per_reason(store, &s.id, &place, &format!("{place} {state}, {why}")) {
            continue;
        }
        let cut = format!("`wsp worklist cut {} {} --why \"…\"` takes it out of the group.", w.id, s.id);
        let verbs = match stranded {
            _ if elsewhere.is_some() => cut,
            true => format!(
                "`wsp despawn {row}` ends the seat that holds it and the run then starts it (`wsp release {row}` where \
                 no seat is left to end); {cut}",
                row = s.id
            ),
            false => format!(
                "`wsp unpark {row}` puts it back to todo and the run starts it once nobody claims it (`wsp despawn {row}` \
                 ends a seat still holding it); {cut}",
                row = s.id
            ),
        };
        stamp(store, &format!("{} group {at}: waits on {}: {state}, {why}. {verbs}", w.id, s.id));
        lapse_parked(store, &w.id, "the reason the run waits on it changed", |row| row == s.id);
        let text = format!("{}\n\nGroup {at}: {why}.\n\n{verbs}", parked_headline(&s.id, &w.id));
        let q = Message::question(Party::wsp(), Kind::Note, &text, Waiting::new("", &s.id))
            .about(About::Task(s.id.clone()))
            .for_the_person();
        if let Err(e) = message::raise(store, &q) {
            stamp(store, &format!("{} group {at}: the wait on {} could not be raised to the person: {e}", w.id, s.id));
        }
    }
}

/// How young a claim may be and still not be released for a seat the manager
/// does not list (`wsp-344`): a seat just started can claim its row a moment
/// before the manager's seat table names it.
const GONE_CLAIM_AFTER: i64 = 60;

/// Every claim whose seat the manager reports absent, released on this tick,
/// with the reason on the row's `## Log` (`wsp-344`).
///
/// **Absent is [`Seats::absent`]: every backend answered and none has the
/// seat** — the manager's seat table, not `ps`, and never `None`, which is a
/// machine nobody can see. A far seat (one whose record names a machine) is
/// left alone: a machine that is gone is `wsp despawn <row> --lost`, which a
/// person says, because "lost" is a claim about a machine. The row's status is
/// not touched: what picks a `doing` row back up is the run's, or `wsp reopen`.
/// Returns the rows released.
pub fn gone_seat_claims(store: &Store, seats: &dyn Seats) -> Vec<String> {
    let mut released = Vec::new();
    for (row, claim) in store.claims() {
        let claimed_at = claim.get("claimed_at").and_then(|v| v.as_str()).unwrap_or_default();
        if util::epoch_of(claimed_at) > 0 && util::since(claimed_at) < GONE_CLAIM_AFTER {
            continue;
        }
        let Some(seat) = crate::ending::seat_of(store, &row) else { continue };
        if !crate::place_compound::seat_machine(store, &seat).is_empty() || !seats.absent(&seat) {
            continue;
        }
        let why = format!("its seat {seat} is gone — the manager holds no such seat, so wsp released the claim");
        if !seats.release_gone(store, &row, &seat, &why) {
            continue;
        }
        released.push(format!("{row} ({seat})"));
    }
    if !released.is_empty() {
        stamp(store, &format!("claim(s) whose seat is gone, released: {}", released.join(" ")));
        store.git_commit(&format!("wsp: release {} — seat gone", released.join(" ")));
    }
    released
}

/// [`skipped`]'s notice for a member that lands by merge (`wsp-350`,
/// EdJ/wsp#6): it waits for its PR to merge, and nobody is told to land it —
/// the notice that said "land" was followed by seats after the governor had
/// said the run would not land, and put unreviewed work on a local trunk
/// nobody else had. Once per reason, as the notice it replaces. A member
/// whose hold is not in yet still owes its review, and is told so.
fn waiting_for_merge(store: &Store, w: &Worklist, s: &worklist::Standing, by: &crate::lands::Said, held: bool) {
    use crate::lands::WAITING;
    let id = &s.id;
    let word = s.settlement.word();
    let said = format!("{WHY_NOT} {id} is at {word}, {WAITING}: it lands by merge ({}), so wsp does not land it.", by.words());
    if !said_once_per_reason(store, id, &format!("{WHY_NOT} {id} is at "), &said) {
        return;
    }
    let owed = if held { String::new() } else { format!(" {}", Flow::ByMerge.owes(id)) };
    crate::cycle::tell_logged(store, w, &format!(
        "{id} in the {} run is at {word}, {WAITING} — it lands by merge ({}), so neither wsp nor its seat lands it: \
         the reviewer merges its PR, and the row lands when its commits reach the remote's trunk.{owed}",
        w.id,
        by.words()
    ));
    if !store.panes_for_task(id).is_empty() {
        tell_member(store, id, &format!(
            "wsp: {id} is at {word}, {WAITING} — it lands by merge ({}), so never `wsp land` it or land by hand. \
             Push your branch and open its PR if there is none; the row lands when the PR merges.{owed}",
            by.words()
        ));
    }
}

/// How long after a member was told to land the run waits before it lands for
/// the member, if the member's seat has done nothing in that time.
const LAND_GRACE: i64 = 5 * 60;

/// The marker on a member's log that the run has taken its land on itself,
/// keyed on the instant of the notice it follows so it is made once per wait.
const LAND_TAKEN: &str = "wsp: the run is landing this member itself, after the notice of";

/// A member at `review` with commits the trunk has not got, told to land, whose
/// seat has sat idle or gone since: the run lands it (`wsp-328`).
///
/// **The same shape as a check that never started** — the run waits, a seat
/// holds a claim and does nothing, and the cycle logged the wait every minute —
/// seen on `compounding-040`, whose agent moved itself to review without
/// landing and sat at its prompt until the primary seat ran `wsp land` for it.
///
/// **A land is the member's own act, and this is the exception** with its
/// conditions written down. Only after the notice above has been out for
/// [`LAND_GRACE`]; only when the seat is gone, holds no agent, or reads idle
/// and is not waiting on a question of the person's; never over a seat that is
/// working, blocked, or that nothing can read. `wsp land --for-run` refuses
/// uncommitted work as it always does and **aborts** a rebase that does not
/// apply, so a conflict leaves the tree as the member left it and goes to the
/// person as a flag rather than half-resolved.
///
/// **Once per notice**, by the marker, because a land that failed is not
/// retried every minute against the same tree; a member that returns to review
/// with a new notice is a new wait.
fn landed_for_an_idle_seat(store: &Store, seats: &dyn Seats, w: &Worklist, at: usize, pos: &Position) {
    let now = util::epoch_secs();
    let mut asks = None;
    for s in pos.members.iter().filter(|s| s.without_a_verifier()) {
        // `wsp-350`: a row that lands by merge is the reviewer's to land, idle
        // seat or not.
        if crate::lands::by_merge(store, &s.id) {
            continue;
        }
        let Some(t) = store.find_task(&s.id) else { continue };
        let log = t.section("Log").unwrap_or_default();
        let Some(notice) = log.lines().filter(|l| l.contains(WHY_NOT) && l.contains("not on the trunk")).last() else { continue };
        let Some(told_at) = stamp_of(notice) else { continue };
        if now - told_at < LAND_GRACE {
            continue;
        }
        let seat = store.panes_for_task(&s.id).into_iter().next();
        let cause = match &seat {
            None => "it has no seat".to_string(),
            Some(seat) if seats.absent(seat) => format!("{seat} is gone"),
            Some(seat) => match seats.state(seat) {
                Some(State::Gone | State::Empty) => format!("{seat} holds no agent"),
                Some(State::Idle) => {
                    let asks = asks.get_or_insert_with(|| crate::waiting::Asks::read(store));
                    let shells = seats.shells(&[seat]);
                    if crate::waiting::reading(Some(State::Idle), asks, &shells, seat, &s.id).is_some() {
                        continue;
                    }
                    format!("{seat} has sat idle {} min since it was told", (now - told_at) / 60)
                }
                _ => continue,
            },
        };
        let instant = notice.trim_start_matches("- ").split_whitespace().next().unwrap_or_default();
        if !told_of_verdict(store, &s.id, &format!("{LAND_TAKEN} {instant}")) {
            continue;
        }
        let id = &s.id;
        let landed = land_for_the_run(id);
        worklist::refs_moved();
        match landed {
            Ok(()) => {
                stamp(store, &format!("{} group {at}: {id} was not landed {} min after it was told — {cause} — so the run landed it", w.id, (now - told_at) / 60));
                crate::cycle::tell_logged(store, w, &format!(
                    "{id} sat at review without landing ({cause}), so wsp ran `wsp land {id}` for it: the commits are on the trunk \
                     and its verifier starts on the land."
                ));
                if seat.is_some() {
                    tell_member(store, id, &format!("wsp: {id} is landed — wsp ran `wsp land {id}` for you. Nothing is owed."));
                }
            }
            Err(why) => {
                let why = util::truncate(why.trim(), 400);
                let fix = to_clear(id, &why);
                stamp(store, &format!("{} group {at}: {id} was not landed and the run could not land it ({cause}): {} {fix}", w.id, first_line(&why)));
                use crate::message::{self, About, Kind, Message, Party};
                let text = format!(
                    "{id}: the run could not land it, and the {} run waits on it\n\n\
                     {id} is at review with commits not on the trunk, and {cause}. wsp tried `wsp land {id}`: {why}\n\n\
                     {fix}",
                    w.id
                );
                let m = Message::new(Party::wsp(), Kind::Note, &text).about(About::Task(id.clone()));
                let _ = message::raise(store, &m);
                crate::cycle::tell_logged(store, w, &format!(
                    "{id} sat at review without landing ({cause}) and `wsp land {id}` for it failed: {why}. {fix} The person is flagged."
                ));
            }
        }
    }
}

/// What clears a land the run could not make, with the verbs (`wsp-338`).
///
/// On retro-8 the whole of what a person read was "the rebase onto master does
/// not apply cleanly: deps: compound -> /mnt/… (unchanged; a sibling of the main
/// checkout …)" — a hook's chatter where the conflict should be, and no verb.
/// [`crate::cmd_checkout`] now leads with the conflicting paths; this names the
/// two ways out, by the paths when it has them.
fn to_clear(id: &str, why: &str) -> String {
    let paths = why
        .lines()
        .find_map(|l| l.split_once("conflict in ").map(|(_, p)| p.trim().trim_end_matches('.').to_string()))
        .filter(|p| !p.is_empty());
    match paths {
        Some(p) => format!(
            "To clear it: in {id}'s tree, `git rebase <trunk>`, resolve {p}, `git rebase --continue`, then `wsp land {id}`; \
             or `wsp reopen {id} \"rebase onto the trunk: resolve {p}\"` to have a seat do it."
        ),
        None => format!(
            "To clear it: fix what git names in {id}'s tree, then `wsp land {id}`; or `wsp reopen {id} \"what is owed\"` to have a seat do it."
        ),
    }
}

/// The first line of a refusal, which [`crate::cmd_checkout`] makes the one that
/// says what failed and on what.
fn first_line(why: &str) -> &str {
    why.lines().next().unwrap_or(why).trim()
}

/// `wsp land <id> --for-run`, as a process, from nowhere in particular: the
/// verb finds the tree from the task's project, and the daemon stands in none.
fn land_for_the_run(id: &str) -> Result<(), String> {
    if cfg!(test) {
        #[cfg(test)]
        return tests::LANDED_FOR.with(|l| {
            l.borrow_mut().push(id.to_string());
            tests::LAND_FAILS.with(|f| f.borrow().clone()).map_or(Ok(()), Err)
        });
    }
    let exe = wsp_base::util::self_exe().map_err(|e| e.to_string())?;
    let out = wsp_base::calls::Command::new(exe)
        .args(["land", id, "--for-run"])
        .current_dir("/")
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| e.to_string())?;
    match out.status.success() {
        true => Ok(()),
        false => Err(String::from_utf8_lossy(&out.stderr).trim().to_string()),
    }
}

/// The marker in a member's `## Log` for "the seat has been told this member is
/// waiting, and here is why".
const WHY_NOT: &str = "wsp: this member is waiting because";

/// Whether the seat still has to be told this, and records that it has.
///
/// **A marker holding the reason, not a bare flag.** `false` only when the last
/// line says this exact sentence — so a member that lands and then waits on
/// something else is told again, because a governor told "it has not landed"
/// ten minutes ago and now told nothing has learned that something changed.
///
/// **The comparison reads the sentence and not the line, and the timestamp is the
/// reason that is worth saying.** `## Log` entries are dated by `append_dated`,
/// and this used to build the same `- <now> <said>` to compare against, so "the
/// seat has already been told this" was true only when the two passes fell in the
/// same wall-clock second. Two passes a minute apart — which is what
/// [`EVERY`] means — never are, so the marker never matched and this always
/// returned `true`. Nothing showed, because the wake spool dedupes the sentence
/// and the seat heard it once either way; the function was inert and its own test
/// was a clock. A test that asserts a sentence is told once passed about one run
/// in four, which is the rate the two ticks happen to straddle a second.
fn told_once(store: &Store, id: &str, said: &str) -> bool {
    store.locked(|| {
        let Some(mut t) = store.find_task(id) else { return false };
        let last = t
            .section("Log")
            .and_then(|l| l.lines().last().map(|x| x.trim().to_string()))
            .unwrap_or_default();
        if undated(&last) == said {
            return false;
        }
        t.log(said);
        t.touch();
        store.save_task(&t).is_ok()
    })
}

/// Whether the seat still has to be told about this verdict, and records that
/// it has: anywhere in the member's `## Log`, because the sentence carries the
/// verdict's own instant and so cannot recur for a different one.
///
/// **Not [`told_once`]**, for two reasons. That one asks about the *last* line,
/// so a governor's note on a stalled member would buy a second tell of the same
/// stall. And it touches the member — which for one with no landing *is* the
/// re-verify key ([`crate::cycle::open_verifier`] falls back to `updated`), so
/// wsp's own bookkeeping about a block would start a verifier over it.
fn told_of_verdict(store: &Store, id: &str, said: &str) -> bool {
    store.locked(|| {
        let Some(mut t) = store.find_task(id) else { return false };
        let log = t.section("Log").unwrap_or_default();
        if log.lines().any(|l| undated(l.trim()) == said) {
            return false;
        }
        crate::log::note(store, &mut t, said).is_ok()
    })
}

/// The marker on a member's `## Log` that `cycle.log` has said why the member
/// waits at review with nothing started — [`crate::cycle::step`]'s line after it.
pub const LOGGED_WHY: &str = "wsp: cycle.log has said:";

/// Whether `said` is new for this member since the last time a sentence of its
/// `kind` was recorded, and records it when it is (`wsp-338`).
///
/// **The newest line of its kind, not the last line of the log.** [`told_once`]
/// asks about the last line, so any later line — the run's own [`LAND_TAKEN`]
/// marker, a governor's note — bought the same sentence again: on retro-8,
/// compound-react-040's seat had been released, and the run said "commit what
/// is left … and end with `wsp review` again" every tick for eight minutes, to a
/// seat that did not exist. A reason that changes is said again because the
/// sentence changed; so is one after a new agent, a send-back, a ready or a
/// landing, which make it a new wait. Not touched, for [`told_of_verdict`]'s
/// reason: `updated` can be the re-verify key.
pub fn said_once_per_reason(store: &Store, id: &str, kind: &str, said: &str) -> bool {
    store.locked(|| {
        let Some(mut t) = store.find_task(id) else { return false };
        let log = t.section("Log").unwrap_or_default();
        let newest = log.lines().map(|l| undated(l.trim())).filter(|l| l.starts_with(kind) || a_new_wait(l)).last();
        if newest == Some(said) {
            return false;
        }
        crate::log::note(store, &mut t, said).is_ok()
    })
}

/// A `## Log` line after which a member's wait at review is a new one.
fn a_new_wait(line: &str) -> bool {
    fresh_start(line)
        || line.starts_with(crate::cycle::SENT_BACK)
        || line.contains(crate::cycle::RESEAT_ASKED)
        || line.starts_with(READY)
        || line.starts_with(LANDED)
        || line.starts_with("parked: ")
}

/// One `## Log` line with its date taken off, which is what a reader compares.
///
/// **The date is decoration and the sentence is the content**, so a comparison
/// that kept the date would be asking whether it is the same *instant* rather than
/// the same *sentence*. A stamp that is not a stamp is left alone rather than
/// stripped blindly, so a hand-written line beginning with a word that happens to
/// look like a date cannot have its first word eaten.
fn undated(line: &str) -> &str {
    let Some(rest) = line.strip_prefix("- ") else { return line };
    match rest.split_once(' ') {
        Some((stamp, said)) if util::is_stamp(stamp) => said,
        _ => rest,
    }
}

/// One dated line in `cycle.log`.
///
/// Through [`crate::store::log_line`], so a repair's lines and the run steps' are
/// in one file in one order — and **recorded in memory under `cfg(test)`** as
/// well as written, so a test can read what was said from either.


#[cfg(any(test, feature = "test-support"))]
#[cfg_attr(not(test), allow(unused_imports, dead_code))]
pub mod tests {
    use super::*;
    use crate::cycle::tests::{ENDED, MEMBER_TOLD, RESEATED, SPAWNED, TOLD};
    use crate::model::{Group, WorklistStatus};
    use std::path::{Path, PathBuf};
    use wsp_base::calls::Command;

    thread_local! {
        /// The members the run landed for itself on this thread (`wsp-328`).
        pub static LANDED_FOR: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
        /// Set, and every such land fails with it.
        pub static LAND_FAILS: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
    }

    /// The seats a fake answers for. `None` in the map is a seat nobody can say
    /// anything about, which is deliberately not the same as one reading `Gone`.
    pub struct Fake(std::collections::BTreeMap<String, Option<State>>);

    impl Fake {
        pub fn new(pairs: &[(&str, Option<State>)]) -> Fake {
            Fake(pairs.iter().map(|(s, v)| (s.to_string(), *v)).collect())
        }

        pub fn empty() -> Fake {
            Fake(Default::default())
        }
    }

    impl Seats for Fake {
        fn state(&self, seat: &str) -> Option<State> {
            self.0.get(seat).copied().flatten()
        }

        /// **The `Fake`'s own reading is that an unlisted seat is *not* absent.**
        /// `state` answers `None` for every seat it was not scripted for, which is
        /// also what it answers for a machine that could not be asked, and the
        /// default keeps that meaning. A test that wants the other answer names
        /// the seat in [`absent`], which is the point of it being separate.
        fn absent(&self, _seat: &str) -> bool {
            false
        }
    }

    /// A governor seat that reads `gone` on a running list is replaced on the
    /// first tick, with no `advance` and a line saying why (`wsp-386`).
    #[test]
    fn a_governor_that_reads_gone_is_reseated_on_the_first_tick_and_the_log_says_why() {
        let (_env, store) = in_flight("seat-gone-at-once");
        seated(&store, "run", "w1", "cpd-1", "", "");
        a_pass(&store, &Fake::new(&[("cpd-1", Some(State::Gone))]));
        assert_eq!(reseated(), vec!["run".to_string()]);
        assert!(stamped().iter().any(|l| l.contains("the seat reads gone and this list is running — seating a successor")));
    }

    /// A seat wsp ended for a hold (`wsp-618`) is filled once the hold
    /// expires, though the list is still held, and is not reported as one that
    /// died.
    #[test]
    fn a_seat_ended_for_a_hold_is_reseated_when_the_hold_expires_and_not_before() {
        let (_env, store) = in_flight("seat-held-expired");
        seated(&store, "run", "w1", "cpd-1", "", "");
        crate::governors::vacate(&store, "run");
        store.edit_governor("run", |r| {
            r.as_object_mut().map(|o| o.insert(crate::stand_down::AWAY.into(), serde_json::json!(util::now_iso()))).is_some()
        });
        let mut w = store.worklist("run").unwrap();
        w.set_status(WorklistStatus::Held);
        w.held_until = Some(util::iso_at(util::epoch_secs() + 86_400));
        store.save_worklist(&w).unwrap();
        let gone = Fake::new(&[("cpd-1", Some(State::Gone))]);
        a_pass(&store, &gone);
        assert!(reseated().is_empty(), "nobody while the hold stands");

        w.held_until = Some(util::iso_at(util::epoch_secs() - 60));
        store.save_worklist(&w).unwrap();
        a_pass(&store, &gone);
        assert_eq!(reseated(), vec!["run".to_string()]);
        let log = stamped();
        assert!(log.iter().any(|l| l.contains("its hold has expired — seating a successor")), "{log:?}");
        assert!(!log.iter().any(|l| l.contains("how it ended")), "{log:?}");
    }

    /// A member's question to a list whose seat was ended for a 24-hour hold
    /// (`wsp-1026`) seats a successor on the next pass, the hold still
    /// standing; tells in the spool and a flag on the member still wait.
    #[test]
    fn a_members_question_to_a_list_away_for_a_hold_seats_a_successor_and_an_fyi_waits() {
        let (_env, store) = in_flight("seat-held-asked");
        seated(&store, "run", "w1", "cpd-1", "", "");
        crate::governors::vacate(&store, "run");
        store.edit_governor("run", |r| {
            r.as_object_mut().map(|o| o.insert(crate::stand_down::AWAY.into(), serde_json::json!(util::now_iso()))).is_some()
        });
        let mut w = store.worklist("run").unwrap();
        w.set_status(WorklistStatus::Held);
        w.held_until = Some(util::iso_at(util::epoch_secs() + 86_400));
        store.save_worklist(&w).unwrap();
        let gone = Fake::new(&[("cpd-1", Some(State::Gone))]);

        // FYI: two tells in the post's spool, and a flag on the member.
        crate::cycle::install_tests::OWED.with(|o| o.borrow_mut().insert("run".into(), 2));
        let flag = crate::message::Message::new(crate::message::Party::pane("cpd-9", ""), crate::message::Kind::Note, "fyi")
            .about(crate::message::About::Task("m-1".into()));
        store.save_message(&flag).unwrap();
        a_pass(&store, &gone);
        assert!(reseated().is_empty(), "an FYI waits for the pass or the expiry");

        let q = crate::message::Message::question(
            crate::message::Party::pane("cpd-1", ""),
            crate::message::Kind::Note,
            "which of the two?",
            crate::message::Waiting::new("cpd-1", "m-1"),
        )
        .about(crate::message::About::Task("m-1".into()));
        store.save_message(&q).unwrap();
        a_pass(&store, &gone);
        crate::cycle::install_tests::OWED.with(|o| o.borrow_mut().clear());
        assert_eq!(reseated(), vec!["run".to_string()], "the hold still stands, and the question is answered now");
        let log = stamped();
        assert!(log.iter().any(|l| l.contains("a member's question waits on it — seating a successor")), "{log:?}");
        assert!(!log.iter().any(|l| l.contains("how it ended")), "{log:?}");
    }

    /// A seat that records what it is sent and pressed (`wsp-420`).
    pub struct Orders {
        state: Option<State>,
        typed: bool,
        sent: std::cell::RefCell<Vec<String>>,
        pressed: std::cell::Cell<u32>,
    }

    impl Seats for Orders {
        fn state(&self, _seat: &str) -> Option<State> {
            self.state
        }
        fn typed(&self, _seat: &str) -> Option<bool> {
            Some(self.typed)
        }
        fn press(&self, _seat: &str) -> bool {
            self.pressed.set(self.pressed.get() + 1);
            true
        }
        fn resend(&self, _seat: &str, text: &str) -> Option<crate::place::Result<crate::place::Delivery>> {
            self.sent.borrow_mut().push(text.to_string());
            Some(Ok(crate::place::Delivery::Unconfirmed))
        }
    }

    pub fn stall(open: bool, secs: i64) -> crate::stuck::Stall {
        crate::stuck::Stall { kind: crate::stuck::Kind::SelfWait, command: "until ! pgrep -f x; do sleep 1; done".into(), at: 1000, secs, open }
    }

    #[test]
    fn a_stalled_command_is_told_to_the_seat_once_and_the_seconds_it_held_are_logged() {
        let (_env, store) = in_flight("stuck-self");
        let working = Orders { state: Some(State::Working), typed: false, sent: Default::default(), pressed: Default::default() };
        stuck_tick_with(&store, &working, &|_| vec![stall(true, 400)], &|_| Vec::new());
        stuck_tick_with(&store, &working, &|_| vec![stall(true, 460)], &|_| Vec::new());
        assert_eq!(working.sent.borrow().len(), 1, "told once: {:?}", working.sent.borrow());
        assert!(working.sent.borrow()[0].contains("waiting on itself"), "{:?}", working.sent.borrow());
        assert_eq!(stuck_seats(&store).get("cpd-1").map(|(k, _)| *k), Some(crate::stuck::Kind::SelfWait));
        stuck_tick_with(&store, &working, &|_| vec![stall(false, 505)], &|_| Vec::new());
        assert!(stuck_seats(&store).is_empty());
        assert!(stamped().iter().any(|l| l.contains("cpd-1") && l.contains("ended after 505s")), "{:?}", stamped());
    }

    #[test]
    fn a_seat_waiting_on_itself_is_told_the_fix_on_the_first_tick_and_its_shell_is_ended() {
        let (_env, store) = in_flight("stuck-ended");
        let working = Orders { state: Some(State::Working), typed: false, sent: Default::default(), pressed: Default::default() };
        let asked = std::cell::RefCell::new(Vec::<String>::new());
        stuck_tick_with(&store, &working, &|_| vec![stall(true, 50)], &|seat| {
            asked.borrow_mut().push(seat.to_string());
            vec![4242]
        });
        assert_eq!(*asked.borrow(), vec!["cpd-1".to_string()], "its shell is ended on the tick that finds it");
        let sent = working.sent.borrow();
        assert_eq!(sent.len(), 1, "told on that same tick: {sent:?}");
        for said in ["waiting on itself", "finds the shell running the loop", "wait on a pid", "while kill -0 <pid>", "wsp ended it (pid 4242)", "returned with no result"] {
            assert!(sent[0].contains(said), "{said}: {}", sent[0]);
        }
        assert!(stamped().iter().any(|l| l.contains("cpd-1") && l.contains("pid 4242")), "{:?}", stamped());
        // The call returned: the next tick logs the seconds and asks nothing more.
        stuck_tick_with(&store, &working, &|_| vec![stall(false, 52)], &|_| panic!("ended once"));
        assert!(stuck_seats(&store).is_empty());
    }

    #[test]
    fn a_stall_of_another_shape_is_told_and_nothing_is_ended() {
        let (_env, store) = in_flight("stuck-cat");
        let working = Orders { state: Some(State::Working), typed: false, sent: Default::default(), pressed: Default::default() };
        let cat = crate::stuck::Stall { kind: crate::stuck::Kind::BareCat, command: "cat".into(), at: 1000, secs: 60, open: true };
        stuck_tick_with(&store, &working, &|_| vec![cat.clone()], &|_| panic!("only a self-wait is ended"));
        assert_eq!(working.sent.borrow().len(), 1);
        assert!(!working.sent.borrow()[0].contains("wsp ended it"));
    }

    /// **wsp-634: a governor that refuses every tell is ended, once, and the
    /// reason is in both logs.** An idle seat whose composer reads empty and whose
    /// hook never fires is refused by its supervisor on every tick; a count short
    /// of the threshold leaves it, a mid-turn seat is left, and at the threshold
    /// the seat is ended (so the reconciler seats a successor) and its count
    /// starts over.
    #[test]
    fn a_governor_that_has_refused_for_five_ticks_is_ended_and_the_list_log_says_why() {
        let (_env, store) = in_flight("refusing");
        seated(&store, "run", "w1", "cpd-1", "", "");
        let idle = Fake::new(&[("cpd-1", Some(State::Idle))]);
        let refuse = || {
            crate::refusals::refuse(&store, "run", "cpd-1: refused");
        };
        for _ in 0..crate::refusals::REFUSED_TICKS - 1 {
            refuse();
        }
        refusal_tick(&store, &idle);
        assert!(ended().is_empty(), "four refusals are not yet a deaf seat");

        refuse();
        refusal_tick(&store, &Fake::new(&[("cpd-1", Some(State::Working))]));
        assert!(ended().is_empty(), "a seat mid-turn is hearing something");

        refusal_tick(&store, &idle);
        assert_eq!(ended(), vec!["cpd-1".to_string()]);
        assert!(crate::refusals::refusing(&store).is_empty(), "the successor starts its own count");
        let said = stamped().join("\n");
        assert!(said.contains("cpd-1 refused delivery 5 ticks running (cpd-1: refused) — ended so a successor is seated"), "{said}");
        let log = store.worklist("run").unwrap().render();
        assert!(log.contains("refused delivery 5 ticks running"), "the list's own log: {log}");
    }

    /// **wsp-125: under the orders machine a governor is deaf when its orders
    /// fail at the cap**, and it is ended as wsp-634 ends one — not mid-turn,
    /// once, the reason in both logs — with nothing counted in
    /// `refused-deliveries.json`.
    #[test]
    fn under_the_orders_machine_a_governor_whose_orders_fail_at_the_cap_is_ended_once() {
        let (_env, store) = in_flight("deaf-orders");
        seated(&store, "run", "w1", "cpd-1", "", "");
        let opened = crate::refusals::tests::open(&store, &["cpd-1"]);
        let door = crate::refusals::door(&store).unwrap();
        let idle = Fake::new(&[("cpd-1", Some(State::Idle))]);
        let sent = door.send("cpd-1", "a wake", "wake:run:cpd-1:1").unwrap();
        refusal_tick(&store, &idle);
        assert!(ended().is_empty(), "an order still out is not a deaf seat");

        crate::refusals::tests::fail(&opened.0, &sent.id, "cpd-1: refused");
        refusal_tick(&store, &Fake::new(&[("cpd-1", Some(State::Working))]));
        assert!(ended().is_empty(), "a seat mid-turn is hearing something");

        refusal_tick(&store, &idle);
        refusal_tick(&store, &idle);
        assert_eq!(ended(), vec!["cpd-1".to_string()], "ended once, though its order stays failed");
        let said = stamped().join("\n");
        assert!(said.contains("cpd-1 refused delivery until its order failed at the cap (cpd-1: refused) — ended so a successor is seated"), "{said}");
        let log = store.worklist("run").unwrap().render();
        assert!(log.contains("failed at the cap"), "the list's own log: {log}");
        assert!(!store.state.join("refused-deliveries.json").exists(), "nothing counted in the file");
    }

    /// **wsp-125: a stall under the orders machine is one order.** Told on the
    /// tick that finds it, nothing more sent or said while it stays open, and
    /// `stuck-commands.json` never written: the record is the folded stall.
    #[test]
    fn under_the_orders_machine_a_stall_told_once_and_still_open_sends_nothing_more() {
        let (_env, store) = in_flight("stuck-orders");
        let opened = crate::refusals::tests::open(&store, &["cpd-1"]);
        let working = Orders { state: Some(State::Working), typed: false, sent: Default::default(), pressed: Default::default() };
        stuck_tick_with(&store, &working, &|_| vec![stall(true, 400)], &|_| vec![4242]);
        stuck_tick_with(&store, &working, &|_| vec![stall(true, 460)], &|_| panic!("ended once"));
        assert!(working.sent.borrow().is_empty(), "nothing typed past the orders machine: {:?}", working.sent.borrow());
        let orders = opened.0.orders_for(&wsp_store_contract::SeatId("cpd-1".into()), &[]).unwrap();
        assert_eq!(orders.len(), 1, "one order for one stall: {orders:?}");
        assert!(orders[0].text.contains("waiting on itself"), "{}", orders[0].text);
        let said = stamped();
        let told = said.iter().filter(|l| l.contains("cpd-1: a command has been")).count();
        assert_eq!(told, 1, "said once: {said:?}");
        assert!(said.iter().any(|l| l.contains("pid 4242")), "{said:?}");
        assert!(!store.state.join(STUCK_FILE).exists(), "stuck-commands.json is not written");

        // Another stall, another start: another order.
        let later = crate::stuck::Stall { at: 2000, ..stall(true, 30) };
        stuck_tick_with(&store, &working, &|_| vec![later.clone()], &|_| Vec::new());
        assert_eq!(opened.0.orders_for(&wsp_store_contract::SeatId("cpd-1".into()), &[]).unwrap().len(), 2);
        assert!(!store.state.join(STUCK_FILE).exists());
    }

    /// A [`Fake`] that also says which seats are **positively** not there — every
    /// backend has answered and none has them.
    ///
    /// The state a closed governor pane reads: `state` says nothing about it and
    /// `absent` says yes. Without this the fixture could not express the case
    /// `wsp-148` is about, which is why the defect it found was found by running
    /// wsp rather than by testing it.
    /// The seat a fake can answer about *and* report gone: `state` is `None` and
/// `absent` is true, which is what a closed pane is.
#[derive(Default)]
pub struct Absent(pub Vec<String>);

impl Seats for Absent {
    fn state(&self, _seat: &str) -> Option<State> {
        None
    }
    fn absent(&self, seat: &str) -> bool {
        self.0.iter().any(|s| s == seat)
    }
    /// What the engine can see of a release: binding, claim and the log line.
    /// The act itself is the seats': `cmd_spawn::from_repair`'s
    /// `a_gone_seats_claim_is_released_on_the_next_tick_with_a_line_on_the_row`
    /// runs the real one under the same tick.
    fn release_gone(&self, store: &Store, row: &str, seat: &str, why: &str) -> bool {
        store.clear_binding(seat);
        store.clear_claim(row);
        if let Some(mut t) = store.task(row) {
            t.log(&format!("released · {why}"));
            store.save_task(&t).unwrap();
        }
        true
    }
}

    /// What `cycle.log` was told, on either path.
    ///
    /// **One record and not two.** `cycle::log_line` is the only writer — the
    /// reconciler logs through it rather than opening the file itself — so a
    /// repair's lines and the run steps' lines come out of one list in one
    /// order, and a test reading "what did the run say" reads both.
    pub fn stamped() -> Vec<String> {
        crate::cycle::tests::SAID.with(|s| s.borrow_mut().drain(..).collect())
    }

    pub fn member_told() -> Vec<(String, String)> {
        MEMBER_TOLD.with(|t| t.borrow_mut().drain(..).collect())
    }

    pub fn governed() -> Vec<String> {
        TOLD.with(|t| t.borrow_mut().drain(..).collect())
    }

    pub fn ended() -> Vec<String> {
        ENDED.with(|e| e.borrow_mut().drain(..).collect())
    }

    pub fn spawned() -> Vec<(String, String)> {
        SPAWNED.with(|s| s.borrow_mut().drain(..).collect())
    }

    pub fn scratch(tag: &str) -> (util::Isolated, Store) {
        crate::testkit::isolated_store(&format!("repair-{tag}"))
    }

    /// A running list of one group, and the only kind of group the reconciler
    /// touches: one carrying a policy.
    pub fn list(store: &Store, members: &[&str], agent: &str) -> Worklist {
        let mut w = Worklist::new("run", "run");
        w.set_status(WorklistStatus::Running);
        w.set_groups(&[Group {
            members: members.iter().map(|m| m.to_string()).collect(),
            agent: agent.into(),
            ..Group::default()
        }]);
        store.save_worklist(&w).unwrap();
        w
    }

    /// `wsp-933`: terminal output reaches the member cleaned.
    #[test]
    fn terminal_output_told_to_a_member_arrives_cleaned() {
        let (_env, store) = scratch("member-cleaned");
        member(&store, "m-1", Status::Doing);
        crate::cycle::tests::MEMBER_TOLD.with(|t| t.borrow_mut().clear());
        tell_member(&store, "m-1", "the land failed:\nRebasing (1/2)\rRebasing (2/2)\r\x1b[31merror:\x1b[0m could not apply");
        let told = crate::cycle::tests::MEMBER_TOLD.with(|t| t.borrow_mut().drain(..).collect::<Vec<_>>());
        assert_eq!(told, vec![("m-1".to_string(), "the land failed:\nerror: could not apply".to_string())]);
    }

    /// `wsp-933`: a refused tell goes to the governor once, is on the row, and
    /// the tick's retry leaves it; a send-back already pending stays pending.
    #[test]
    fn a_refused_tell_to_a_member_is_reported_once_and_not_retried() {
        let (_env, store) = scratch("member-refused");
        member(&store, "m-1", Status::Doing);
        list(&store, &["m-1"], "claude");
        store.set_binding("cpd-1", serde_json::json!({ "task_id": "m-1" }));
        crate::cycle::tests::MEMBER_TOLD.with(|t| t.borrow_mut().clear());
        crate::cycle::tests::TOLD.with(|t| t.borrow_mut().clear());
        crate::cycle::tests::TELL_PROSE_REFUSED.with(|r| r.set(true));
        tell_member(&store, "cpd-1", "finish, or say what is left");
        crate::cycle::tests::TELL_PROSE_REFUSED.with(|r| r.set(false));
        retry_undelivered_tells(&store, &crate::cycle::tests::Blind);
        assert!(crate::cycle::tests::MEMBER_TOLD.with(|t| t.borrow().is_empty()));
        let governed = crate::cycle::tests::TOLD.with(|t| t.borrow_mut().drain(..).collect::<Vec<_>>());
        assert_eq!(governed.iter().filter(|l| l.contains("cpd-1") && l.contains("NOT told")).count(), 1, "{governed:?}");
        let t = store.find_task("m-1").unwrap();
        assert_eq!(t.section("Log").unwrap().matches(TELL_UNSAYABLE).count(), 1);
        assert!(undelivered_reason(&t).is_none(), "nothing is left to retry");

        // A pending send-back is still owed after another sentence is refused.
        let mut t = store.find_task("m-1").unwrap();
        t.log(&format!("{} the rebase", crate::cycle::SENT_BACK));
        store.save_task(&t).unwrap();
        note_tell_pending(&store, "m-1");
        crate::cycle::tests::TELL_PROSE_REFUSED.with(|r| r.set(true));
        tell_member(&store, "m-1", "another sentence");
        crate::cycle::tests::TELL_PROSE_REFUSED.with(|r| r.set(false));
        assert!(undelivered_reason(&store.find_task("m-1").unwrap()).is_some());
    }

    pub fn member(store: &Store, id: &str, status: Status) {
        let mut t = Task::new(id, id);
        t.set_status(status);
        store.save_task(&t).unwrap();
    }

    /// A running list of one member at `doing`, its claim held and `cpd-1`
    /// bound to it: a run in flight, with something that could be lost.
    pub fn in_flight(tag: &str) -> (util::Isolated, Store) {
        let (env, store) = scratch(tag);
        member(&store, "m-1", Status::Doing);
        list(&store, &["m-1"], "claude");
        claim(&store, "m-1", "cpd-1");
        (env, store)
    }

    pub fn claim(store: &Store, id: &str, seat: &str) {
        store.set_claim(id, serde_json::json!({ "workspace": seat }));
        store.set_binding(seat, serde_json::json!({ "task_id": id }));
    }

    pub fn git_in(repo: &Path, args: &[&str]) -> String {
        let out = Command::new("git")
            .arg("-C")
            .arg(repo)
            .args(args)
            .env_remove("GIT_INDEX_FILE")
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@t")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@t")
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    pub fn repo(env: &util::Isolated, store: &Store) -> PathBuf {
        let repo = env.path("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let mut p = crate::model::Project::new("p");
        p.roots = vec![repo.display().to_string()];
        store.save_project(&p).unwrap();
        repo
    }

    /// A member at `review` in a project whose `m-1` branch is level with the
    /// trunk — its work has landed and its row says nothing about how.
    #[cfg(test)] // `testkit::repo` is engine's dev-dependency
    pub fn landed_member(env: &util::Isolated, store: &Store, ahead: bool) -> String {
        let repo = repo(env, store);
        crate::testkit::repo(&repo);
        git_in(&repo, &["commit", "--quiet", "--allow-empty", "-m", "first"]);
        git_in(&repo, &["checkout", "--quiet", "-b", "m-1"]);
        git_in(&repo, &["commit", "--quiet", "--allow-empty", "-m", "the member's work"]);
        git_in(&repo, &["checkout", "--quiet", "master"]);
        let sha = if ahead {
            // The member's commit is still on its branch, which is what
            // `wsp-142`'s stalled review looked like: settled, not landed, and
            // so no verifier can run.
            String::new()
        } else {
            git_in(&repo, &["merge", "--ff-only", "--quiet", "m-1"]);
            git_in(&repo, &["rev-parse", "master"])
        };
        let mut t = Task::new("m-1", "m-1");
        t.project = Some("p".into());
        t.set_status(Status::Review);
        store.save_task(&t).unwrap();
        list(store, &["m-1"], "claude");
        sha
    }

    /// Backdate the notice a member carries, so a threshold can be crossed
    /// without a test sleeping for ten minutes.
    ///
    /// **Rewriting the log line's own stamp, not `updated`.** That is what the
    /// repair reads — the line is the record, which is the whole reason it is
    /// durable across a daemon restart — so a test that aged `updated` instead
    /// would pass against a repair keyed on the wrong thing, which is the
    /// defect `wsp-136` item 1 is about.
    pub fn age_the_notice(store: &Store, id: &str) {
        let mut t = store.find_task(id).unwrap();
        let log = t.section("Log").unwrap_or_default();
        let aged: Vec<String> = log
            .lines()
            .map(|l| {
                if l.contains(NOTICED) {
                    format!("- 2026-01-01T00:00:00Z{}", &l[10..])
                } else {
                    l.to_string()
                }
            })
            .collect();
        let body = format!("## Log\n\n{}\n", aged.join("\n"));
        crate::model::set_section_in(&mut t.body, "Log", &body);
        store.save_task(&t).unwrap();
    }

    pub fn row_log(store: &Store, id: &str) -> String {
        store.find_task(id).and_then(|t| t.section("Log")).unwrap_or_default()
    }

    pub fn key(store: &Store, id: &str) -> Option<String> {
        landed(&store.find_task(id)?)
    }

    // ---- a governor seat nobody is in ---------------------------------------

    /// One pass of the reconciler, which is the shape every test here takes.
    pub fn a_pass(store: &Store, seats: &dyn Seats) {
        tick(store, seats, &mut Pass::new());
    }

    /// What `wsp-148`'s repair filled a seat on, in order.
    pub fn reseated() -> Vec<String> {
        RESEATED.with(|s| s.borrow_mut().drain(..).collect())
    }

    /// `scope`'s seat is owed `n` lines — somebody has written to it and nobody
    /// has taken it, which is the fact the second trigger reads.
    pub fn held_for(_store: &Store, scope: &str, n: usize) {
        crate::cycle::install_tests::OWED.with(|o| o.borrow_mut().insert(scope.to_string(), n));
    }

    /// A governor seat on `scope`, occupying `room` as `pane`, at a tier.
    pub fn seated(store: &Store, scope: &str, room: &str, pane: &str, model: &str, effort: &str) {
        store.set_governor(
            scope,
            serde_json::json!({
                "workspace": room,
                "pane": pane,
                "host": util::hostname(),
                "since": "2026-10-04T00:00:00Z",
                "kind": "claude",
                "model": model,
                "effort": effort,
            }),
        );
    }

    /// A run with a live governor: the state every seat repair here starts from,
    /// and the one where the answer is *do nothing*.
    #[test]
    fn a_run_whose_governor_is_working_is_left_alone() {
        let (_env, store) = in_flight("seat-live");
        seated(&store, "run", "w1", "cpd-1", "", "");
        a_pass(&store, &Fake::new(&[("cpd-1", Some(State::Idle))]));

        let fills = reseated();
        assert!(fills.is_empty(), "a governor at a prompt is not a vacancy: {fills:?}");
        assert_eq!(crate::governors::vacancy(&store.governors(), "run").unseated, 0);
    }

    /// **The two ticks are the whole delay, and a test that skipped them would
    /// pass against a repair that seated a successor into a pane between
    /// agents.** A pane with a shell in it and no named agent reads `Empty`, and
    /// that is the ordinary state of a seat whose agent was just cleared — so the
    /// first pass records and says so, and starts nobody.
    #[test]
    fn a_seat_that_reads_empty_once_is_counted_and_nobody_is_seated() {
        let (_env, store) = in_flight("seat-one-tick");
        seated(&store, "run", "w1", "cpd-1", "", "");
        a_pass(&store, &Fake::new(&[("cpd-1", Some(State::Empty))]));

        let fills = reseated();
        assert!(fills.is_empty(), "one tick is not two: {fills:?}");
        assert_eq!(
            crate::governors::vacancy(&store.governors(), "run").unseated,
            1,
            "and the count is on the record, where a daemon that execs on install cannot lose it"
        );
        let log = stamped();
        assert!(
            log.iter().any(|l| l.contains("the seat reads empty")),
            "and the pass that noticed says so: {log:?}"
        );
    }

    /// The second tick seats exactly one successor, and **the third does not.**
    /// The claim is written on the record before the process starts, so a tick
    /// that arrives while the spawn is still running finds a scope that is
    /// neither empty nor unseated-and-counted — it is claimed.
    #[test]
    fn the_second_tick_seats_one_successor_and_a_third_ticks_nobody() {
        let (_env, store) = in_flight("seat-two-ticks");
        seated(&store, "run", "w1", "cpd-1", "", "");
        let gone = Fake::new(&[("cpd-1", Some(State::Gone))]);

        let mut fills = Vec::new();
        a_pass(&store, &gone);
        assert_eq!(crate::governors::vacancy(&store.governors(), "run").unseated, 1, "one so far");
        a_pass(&store, &gone);
        fills.extend(reseated());
        a_pass(&store, &gone);
        a_pass(&store, &gone);
        fills.extend(reseated());
        assert_eq!(fills, vec!["run".to_string()], "two ticks seat one successor and no more: {fills:?}");
        assert!(
            crate::governors::vacancy(&store.governors(), "run").reseating.is_some(),
            "the claim is what stopped the second, and it is on the record for the process that took it"
        );
    }

    /// **A seat nobody can be asked about is not a seat that is empty.**
    /// `Seats::state` answers `None` on a machine with no backend answering, and
    /// this is the repair that starts agents: reading an absence as a death would
    /// seat a successor for every running list at the moment the terminal server
    /// is restarting, which is the same failure [`crate::cmd_spawn::Fleet`]'s docs warn about and
    /// it is the one place the warning applies.
    #[test]
    fn a_seat_nobody_can_be_asked_about_is_never_reseated() {
        let (_env, store) = in_flight("seat-unaskable");
        seated(&store, "run", "w1", "cpd-1", "", "");
        a_pass(&store, &Fake::new(&[("cpd-1", None)]));
        a_pass(&store, &Fake::new(&[("cpd-1", None)]));

        let fills = reseated();
        assert!(fills.is_empty(), "an absence is not a death: {fills:?}");
        assert_eq!(crate::governors::vacancy(&store.governors(), "run").unseated, 0);
    }

    /// The other half of `wsp-148`: a list that starts with no seat on its scope
    /// gets one, and does not wait two ticks for it — there is no pane to misread
    /// and no agent that could still be coming up.
    #[test]
    fn a_running_list_with_no_seat_at_all_is_seated_on_the_first_pass() {
        let (_env, store) = in_flight("seat-none");
        a_pass(&store, &Fake::empty());

        assert_eq!(reseated(), vec!["run".to_string()], "governors are wsp's to allocate");
    }

    // ---- wsp-036: under the manager, a reseat is the manager's seat ---------

    /// compound-sup as far as a seat's spawn and its first order go, as
    /// `crates/wire/tests/host.rs`'s fake is: `spawn` prints the handshake and
    /// becomes a sleeping session of its own (ended with this test process at
    /// the latest), and appends `<label> <pid>` to `<run>/spawns`; `deliver`
    /// answers `delivered`. No agent is ever started.
    pub const FAKE_SUP: &str = r#"#!/bin/sh
OWNER=__OWNER__
verb=$1; shift
case "$verb" in
wire-version) echo "9 9" ;;
spawn)
  label=
  while [ $# -gt 0 ]; do
    case "$1" in
      --label) label=$2; shift 2 ;;
      --agent|--cwd|--ephemeral|--cols|--rows) shift 2 ;;
      --) shift; break ;;
      *) shift ;;
    esac
  done
  run=${COMPOUND_RUN_DIR:?}
  mkdir -p "$run"
  name=s$$
  echo "$$" > "$run/$name.sock"
  printf '%s' "$label" > "$run/$name.label"
  echo "$label $$" >> "$run/spawns"
  printf 'sup %s\npid %s\nsocket %s\nrender %s\n' "$$" "$$" "$run/$name.sock" "$run/$name.rsock"
  exec perl -MPOSIX -e 'POSIX::setsid(); exec @ARGV or die' sh -c "trap 'exit 0' TERM; while kill -0 $OWNER 2>/dev/null; do sleep 0.2; done" "$0" spawn --label "$label" </dev/null >/dev/null 2>&1
  ;;
vitals)
  pid=$(cat "$1" 2>/dev/null)
  if [ -n "$pid" ] && kill -0 "$pid" 2>/dev/null; then
    echo "renderer_attached false"; echo "output_at 0"
  else
    echo "no session at $1" >&2; exit 1
  fi
  ;;
deliver)
  sock=$1; id=$2; d=$sock.orders
  mkdir -p "$d"
  if [ -f "$d/$id" ]; then cat "$d/$id"; exit 0; fi
  pid=$(cat "$sock" 2>/dev/null)
  if [ -z "$pid" ] || ! kill -0 "$pid" 2>/dev/null; then echo "no session at $sock" >&2; exit 1; fi
  text=$(cat)
  echo "$id" >> "$d/typed"
  echo "delivered $id" > "$d/$id"
  cat "$d/$id"
  ;;
*) echo "fake compound-sup: no verb $verb" >&2; exit 2 ;;
esac
"#;

    /// `WSP_HOST` back to the isolated default however the test ends: unset
    /// would be the manager, which nothing after this test stands up.
    pub struct Inproc;
    impl Drop for Inproc {
        fn drop(&mut self) {
            std::env::set_var(wsp_wire::host_tcp::ENV, "inproc");
        }
    }

    /// **A person's pause leaves the post empty, and nothing reaches it to
    /// count.** `wsp-173`: native-window read `running` on 2026-10-05 after Ed
    /// paused it, so this pass counted `tooling` unseated and was one tick from
    /// spawning a governor there. Both triggers are tried here — a list whose
    /// post nobody ever filled, which a running list seats on the first pass,
    /// and a vacant post with lines owed to it, which the backlog seats
    /// whatever the list is doing — and neither seats or counts while it is
    /// parked. Resumed, it is an ordinary vacancy again.
    #[test]
    fn a_parked_lists_post_is_never_seated_or_counted_and_a_resume_seats_it() {
        let (_env, store) = in_flight("seat-parked");
        let mut w = store.worklist("run").unwrap();
        w.set_status(WorklistStatus::Parked);
        store.save_worklist(&w).unwrap();
        a_pass(&store, &Fake::empty());
        assert!(reseated().is_empty(), "a post never filled, on a parked list, is left empty");

        store.set_governor(
            "run",
            serde_json::json!({
                "host": util::hostname(), "since": "2026-10-04T00:00:00Z", "kind": "claude",
            }),
        );
        held_for(&store, "run", 2);
        for _ in 0..3 {
            a_pass(&store, &Fake::empty());
        }
        assert!(reseated().is_empty(), "and lines owed to it do not undo the pause");
        assert_eq!(
            crate::governors::vacancy(&store.governors(), "run").unseated,
            0,
            "not counted either: a count is a governor on its way"
        );
        assert!(!will_seat(&store, "run"), "and the sentence about the seat agrees");

        let mut w = store.worklist("run").unwrap();
        w.set_status(WorklistStatus::Running);
        store.save_worklist(&w).unwrap();
        a_pass(&store, &Fake::empty());
        a_pass(&store, &Fake::empty());
        assert_eq!(reseated(), vec!["run".to_string()], "resumed, it is a vacancy like any other");
        let _ = std::fs::remove_dir_all(&store.root);
    }

    /// **A run wsp runs is seated on its own list, though its project has a
    /// governor** — `wsp-202`. wsp-149's acceptance run was governed from the
    /// `wsp` project's seat because the chain stopped at the first post it found,
    /// so nothing was seated for it and its pass rotated the project's governor.
    /// The project's seat here is alive, and the list is seated anyway, on the
    /// first pass, as a post nobody has filled.
    #[test]
    fn a_run_wsp_runs_is_seated_on_its_own_list_though_its_project_has_a_governor() {
        let (_env, store) = in_flight("seat-own");
        let mut t = store.find_task("m-1").unwrap();
        t.project = Some("p".into());
        store.save_task(&t).unwrap();
        seated(&store, "p", "w1", "cpd-9", "", "");
        a_pass(&store, &Fake::new(&[("cpd-9", Some(State::Working))]));

        assert_eq!(reseated(), vec!["run".to_string()], "the run's own post, not the project's");
    }

    /// **And the project's seat is never refilled for it.** A dead project
    /// governor is the project's business — a person's stand-down, or the
    /// backlog trigger if something is owed there — and not this run's, which
    /// has its own post. The line between the two posts, as the wsp seat drew it.
    #[test]
    fn a_dead_project_seat_is_not_refilled_for_a_run_wsp_runs() {
        let (_env, store) = in_flight("seat-not-project");
        let mut t = store.find_task("m-1").unwrap();
        t.project = Some("p".into());
        store.save_task(&t).unwrap();
        seated(&store, "p", "w1", "cpd-9", "", "");
        seated(&store, "run", "w2", "cpd-2", "", "");
        let both = Fake::new(&[("cpd-9", Some(State::Gone)), ("cpd-2", Some(State::Working))]);
        a_pass(&store, &both);
        a_pass(&store, &both);

        assert!(reseated().is_empty(), "the run has its governor, and the project is not its to fill: {:?}", reseated());
    }

    /// **A list run by hand keeps the walk.** `governing_post` looks along the
    /// chain for a post that exists at all rather than for a filled one, so a run
    /// governed from its project's seat is reseated *there* — filling the list
    /// instead would give a run two governors and leave the project's empty.
    #[test]
    fn a_run_by_hand_governed_from_its_project_is_reseated_on_the_project() {
        let (_env, store) = scratch("seat-project");
        member(&store, "m-1", Status::Doing);
        let mut t = store.find_task("m-1").unwrap();
        t.project = Some("p".into());
        store.save_task(&t).unwrap();
        list(&store, &["m-1"], "");
        claim(&store, "m-1", "cpd-1");
        seated(&store, "p", "w1", "cpd-1", "", "");
        a_pass(&store, &Fake::new(&[("cpd-1", Some(State::Gone))]));
        a_pass(&store, &Fake::new(&[("cpd-1", Some(State::Gone))]));

        assert_eq!(reseated(), vec!["p".to_string()], "the project's seat, not a new one on the list");
    }

    /// **A seat on another machine is somebody else's seat.** It reads as no seat
    /// to everything local, and filling those would put a second governor on a run
    /// that already has one — on the machine that cannot see it.
    #[test]
    fn a_seat_held_on_another_host_is_left_to_that_host() {
        let (_env, store) = in_flight("seat-remote");
        store.set_governor(
            "run",
            serde_json::json!({
                "workspace": "w9", "pane": "w9:p1", "host": "somebody-elses-machine",
                "since": "2026-10-04T00:00:00Z", "kind": "claude",
            }),
        );
        a_pass(&store, &Fake::empty());
        a_pass(&store, &Fake::empty());

        let fills = reseated();
        assert!(fills.is_empty(), "another host's governor is not ours to replace");
    }

    /// A seat that comes back stops the count, so a seat that dies again starts
    /// from one tick rather than from whatever it reached before. **Without this
    /// a seat that was once empty is empty enough forever**, and the two-tick
    /// delay `EMPTY_TICKS` exists to buy is not bought at all.
    #[test]
    fn a_seat_that_comes_back_to_life_starts_counting_again_from_one() {
        let (_env, store) = in_flight("seat-recovers");
        seated(&store, "run", "w1", "cpd-1", "", "");
        a_pass(&store, &Fake::new(&[("cpd-1", Some(State::Empty))]));
        assert_eq!(crate::governors::vacancy(&store.governors(), "run").unseated, 1);

        a_pass(&store, &Fake::new(&[("cpd-1", Some(State::Working))]));
        assert_eq!(
            crate::governors::vacancy(&store.governors(), "run").unseated,
            0,
            "a seat with somebody in it is the receipt, and the receipt clears the count"
        );

        a_pass(&store, &Fake::new(&[("cpd-1", Some(State::Empty))]));
        let fills = reseated();
        assert!(fills.is_empty(), "and the delay is paid again, not skipped: {fills:?}");
    }

    /// **The other half of `wsp-148`'s trigger: held items, not a running
    /// list.** A finished list and a project that was never a list both still owe
    /// somebody an answer, and the loop over running lists is the only thing that
    /// puts a governor anywhere — so without this the backlog on exactly those
    /// scopes sits held for ever while `wsp watch --status` reads `reseating`.
    /// This scope has no worklist at all, which is the stronger version.
    #[test]
    fn a_scope_owing_an_answer_with_a_vacant_seat_is_reseated_though_no_list_runs() {
        let (_env, store) = in_flight("seat-held");
        // No list by this name at all, so nothing in the pass above can reach
        // this scope. A *finished* list's own scope would not do since
        // `wsp-177`; see the test below.
        store.set_governor(
            "quiet",
            serde_json::json!({
                "host": util::hostname(), "since": "2026-10-04T00:00:00Z", "kind": "claude",
            }),
        );
        held_for(&store, "quiet", 2);

        let gone = Fake::empty();
        a_pass(&store, &gone);
        assert_eq!(crate::governors::vacancy(&store.governors(), "quiet").unseated, 1, "counted first");
        a_pass(&store, &gone);

        assert!(reseated().contains(&"quiet".to_string()), "nothing else would ever seat this");
        let _ = std::fs::remove_dir_all(&store.root);
    }

    /// **`wsp-177`: a finished list is never reseated, whatever it owes.**
    /// `tokenhub-spec-sync` was `done` at 10:27 on 2026-10-05 and was reseated
    /// at 15:11, then every twenty minutes after, on its backlog. Its log line
    /// said "this list is running". Nothing on a done list is a next step for a
    /// governor. A draft is the same: it has not started, so it has no seat to
    /// keep.
    #[test]
    fn a_done_list_is_never_reseated_though_its_seat_is_dead_and_it_owes_an_answer() {
        for status in [WorklistStatus::Done, WorklistStatus::Draft] {
            let (_env, store) = in_flight(&format!("seat-done-{}", status.as_str()));
            let mut w = store.worklist("run").unwrap();
            w.set_status(status);
            store.save_worklist(&w).unwrap();
            seated(&store, "run", "w1", "cpd-1", "", "");
            held_for(&store, "run", 2);

            let gone = Fake::new(&[("cpd-1", Some(State::Gone))]);
            for _ in 0..4 {
                a_pass(&store, &gone);
            }

            assert!(reseated().is_empty(), "{}: nobody is seated for a list with no next step", status.as_str());
            assert_eq!(
                crate::governors::vacancy(&store.governors(), "run").unseated,
                0,
                "{}: and it is not even counted towards one",
                status.as_str()
            );
            assert!(!will_seat(&store, "run"), "so `--status` says nobody is coming");
            let _ = std::fs::remove_dir_all(&store.root);
        }
    }

    /// The same for a list still marked `running` whose every barrier has been
    /// passed. That is the moment between the last verdict and `done` being
    /// written, and a seat filled in it has nothing to sequence.
    #[test]
    fn a_running_list_whose_every_barrier_has_passed_is_not_reseated() {
        let (_env, store) = in_flight("seat-finished");
        member(&store, "m-1", Status::Review);
        let mut w = store.worklist("run").unwrap();
        let mut groups = w.groups();
        groups[0].verdict = "2026-10-05T10:27:00Z passes".into();
        w.set_groups(&groups);
        store.save_worklist(&w).unwrap();
        assert!(
            worklist::position(&store, &w, Reading::Settled).finished(),
            "the fixture is a run with nothing left ahead of it"
        );
        seated(&store, "run", "w1", "cpd-1", "", "");

        let gone = Fake::new(&[("cpd-1", Some(State::Gone))]);
        for _ in 0..3 {
            a_pass(&store, &gone);
        }
        assert!(reseated().is_empty(), "no next step, so no seat");
        let _ = std::fs::remove_dir_all(&store.root);
    }

    /// **And a scope nobody ever made a seat for is left to the person who wrote
    /// to it.** `wake` reads it as `no seat on this scope`, which is true; seating
    /// a governor for every scope anybody has ever sent a message to is a
    /// different feature and one nobody asked for.
    #[test]
    fn a_scope_owing_an_answer_with_no_seat_record_is_left_alone() {
        let (_env, store) = in_flight("seat-held-none");
        held_for(&store, "quiet", 2);
        a_pass(&store, &Fake::empty());
        a_pass(&store, &Fake::empty());

        assert!(
            !reseated().contains(&"quiet".to_string()),
            "a post nobody created is not a vacancy: {:?}",
            reseated()
        );
        let _ = std::fs::remove_dir_all(&store.root);
    }

    /// **The one this row is about, and the reading it could not express until the
/// rehearsal.** A governor pane that was *closed* is not `Empty` and not `Gone`:
    /// it is a pane no backend has, which `Seats::state` answers `None` for
    /// exactly as it answers `None` for a machine that cannot be reached. Found
    /// by running wsp against a sandbox on 2026-10-05 — the row's whole subject
    /// was invisible to it, and every other reading of a dead seat has a `State`.
    ///
    /// **The two ticks are still two.** Only the reading changed: `absent` is a
    /// fact and can be acted on at once, and the count is not removed, because
    /// this is still a pane a reading had to be asked about twice.
    #[test]
    fn a_governor_pane_that_was_closed_is_reseated_on_the_first_tick() {
        let (_env, store) = in_flight("seat-closed");
        seated(&store, "run", "w1", "cpd-1", "", "");
        let closed = Absent(vec!["cpd-1".to_string()]);

        a_pass(&store, &closed);
        assert_eq!(reseated(), vec!["run".to_string()], "a closed pane is not waited on (wsp-386)");
        assert!(
            stamped().iter().any(|l| l.contains("the seat reads gone") && l.contains("seating a successor")),
            "and the list's log says why"
        );
        let _ = std::fs::remove_dir_all(&store.root);
    }

    /// **And a machine that cannot be asked is still nothing to act on**, which
    /// is the refusal [`Seats::absent`] exists to keep beside that one. Both
    /// answer `None`; only this one is silent rather than empty, and a repair
    /// that treated silence as absence would seat a successor for every running
    /// list at the moment the terminal server is restarting.
    #[test]
    fn a_seat_nobody_can_reach_and_nobody_has_is_still_left_alone() {
        let (_env, store) = in_flight("seat-vanished");
        seated(&store, "run", "w1", "cpd-1", "", "");
        // A fake that cannot see the seat and cannot say it is not there.
        a_pass(&store, &Fake::new(&[("cpd-1", None)]));
        a_pass(&store, &Fake::new(&[("cpd-1", None)]));

        assert!(reseated().is_empty(), "silence is not absence: {:?}", reseated());
        assert_eq!(crate::governors::vacancy(&store.governors(), "run").unseated, 0);
    }

    /// **A seat that reads `gone`, in the shape `reconcile` leaves behind.** Found
    /// by running wsp in a sandbox on 2026-10-05: the rehearsal's governor was
    /// vacated rather than removed, so its record carries `host`, `pane` and
    /// `kind` under `last` and nothing at the top — the shape every other reader
    /// here is tested against is a *live* one, and this is the one the row is
    /// about. The host is the machine's own, so the refusal for another machine's
    /// seat is not what stops it.
    #[test]
    fn a_vacated_seat_on_this_machine_is_reseated_and_not_mistaken_for_a_remote_one() {
        let (_env, store) = in_flight("seat-vacated");
        store.set_governor(
            "run",
            serde_json::json!({
                "last": {
                    "pane": "cpd-5", "workspace": "cpd-5", "kind": "claude",
                    "host": util::hostname(), "since": "2026-10-05T08:52:47Z",
                },
                "vacated": "2026-10-05T08:54:12Z",
            }),
        );
        let closed = Absent(vec!["cpd-5".to_string()]);

        a_pass(&store, &closed);
        assert_eq!(
            crate::governors::vacancy(&store.governors(), "run").unseated,
            1,
            "a vacated seat is read through `last` and counted like any other"
        );
        a_pass(&store, &closed);

        assert_eq!(reseated(), vec!["run".to_string()], "{:?}", reseated());
        let _ = std::fs::remove_dir_all(&store.root);
    }

    /// **A kind compound cannot run is never reseated, and said once.** The
    /// successor would start, read `Unknown` for ever and never be confirmed;
    /// a line per pass would bury `cycle.log` in a decision only a person can
    /// make.
    #[test]
    fn a_seat_whose_kind_compound_cannot_run_is_never_reseated_and_says_so_once() {
        let (_env, store) = in_flight("seat-codex");
        store.set_governor(
            "run",
            serde_json::json!({
                "last": {
                    "pane": "cpd-5", "workspace": "cpd-5", "kind": "codex",
                    "host": util::hostname(), "since": "2026-10-05T08:52:47Z",
                },
                "vacated": "2026-10-05T08:54:12Z",
            }),
        );
        let closed = Absent(vec!["cpd-5".to_string()]);
        for _ in 0..4 {
            a_pass(&store, &closed);
        }

        assert!(reseated().is_empty(), "{:?}", reseated());
        assert!(crate::governors::vacancy(&store.governors(), "run").reseating.is_none(), "nothing claimed");
        let said: Vec<String> = stamped().into_iter().filter(|l| l.contains("compound cannot run")).collect();
        assert_eq!(said.len(), 1, "once, not once a pass: {said:?}");
        let _ = std::fs::remove_dir_all(&store.root);
    }

    /// **And the same record on another machine is left there**, which is the
    /// refusal above and the reason the host is read rather than assumed. A
    /// vacated record has its host under `last`, so a reader that only asked the
    /// top level would see no host at all — and "no host" is not another
    /// machine, it is a seat this one should fill.
    #[test]
    fn a_vacated_seat_held_elsewhere_is_left_to_that_host() {
        let (_env, store) = in_flight("seat-vacated-remote");
        store.set_governor(
            "run",
            serde_json::json!({
                "last": {
                    "pane": "w9:p1", "workspace": "w9", "kind": "claude",
                    "host": "somebody-elses-machine", "since": "2026-10-05T08:52:47Z",
                },
                "vacated": "2026-10-05T08:54:12Z",
            }),
        );
        let closed = Absent(vec!["w9:p1".to_string()]);
        a_pass(&store, &closed);
        a_pass(&store, &closed);

        assert!(reseated().is_empty(), "{:?}", reseated());
        let _ = std::fs::remove_dir_all(&store.root);
    }

    /// **One pass counts a seat once, whatever asked for it.** A scope on a running
    /// list and a scope with a backlog are the same seat, and the first version
    /// of `wsp-148` asked twice — once in the loop over running lists and once
    /// over [`crate::wake::scopes_owed`] — so the two ticks this row buys were
    /// spent by a single pass and the log carried both lines on the same second.
    /// Found by running it in a sandbox on 2026-10-05; every test above passes
    /// against it, because each drives only one of the two triggers.
    #[test]
    fn a_pass_says_the_same_thing_twice_but_counts_it_once() {
        let (_env, store) = in_flight("seat-twice");
        seated(&store, "run", "w1", "cpd-1", "", "");
        // The backlog trigger, pointed at the seat the list already governs.
        held_for(&store, "run", 2);
        let gone = Fake::new(&[("cpd-1", Some(State::Empty))]);

        a_pass(&store, &gone);
        let said = stamped();
        assert_eq!(
            said.iter().filter(|l| l.contains("the seat reads empty")).count(),
            1,
            "one pass, one notice: {said:?}"
        );
        assert_eq!(
            crate::governors::vacancy(&store.governors(), "run").unseated,
            1,
            "and one pass is one tick however many triggers named it"
        );
        assert!(reseated().is_empty(), "so the second tick is still owed: {:?}", reseated());

        a_pass(&store, &gone);
        assert_eq!(reseated(), vec!["run".to_string()], "and that is the second tick");
        let _ = std::fs::remove_dir_all(&store.root);
    }

    /// **The verb and the pass have to answer "is anybody in this seat?" the same
    /// way, and on 2026-10-05 they did not.** `tooling`'s record reads
    /// `workspace: compound, pane: ""`: a workspace with nobody in it. The
    /// reconciler counted that as a vacancy and launched `govern --reseat`, and
    /// the verb — asking [`crate::governors::seat_of_scope`], which stops at the
    /// workspace — refused it. The claim was left on a post nobody was ever
    /// going to fill, for twenty minutes, while the seat stayed empty.
    ///
    /// Asserted as the agreement itself rather than as either reader, because
    /// one reader cannot catch a disagreement with the other.
    #[test]
    fn the_repair_and_the_verb_read_the_same_record_as_the_same_vacancy() {
        let (_env, store) = in_flight("seat-agree");
        // A workspace and an empty pane: exactly `tooling`'s shape.
        store.set_governor(
            "run",
            serde_json::json!({
                "workspace": "compound", "pane": "", "host": util::hostname(),
                "since": "2026-10-02T14:58:04Z", "kind": "",
            }),
        );
        let gone = Fake::empty();

        a_pass(&store, &gone);
        assert_eq!(crate::governors::vacancy(&store.governors(), "run").unseated, 1, "counted as empty");
        a_pass(&store, &gone);
        assert_eq!(
            reseated(),
            vec!["run".to_string()],
            "and the verb must accept what this pass offered it"
        );
        // **The agreement itself, and the launch is a no-op under `cfg(test)`**
        // — so the seat is still vacant here and the record still says so. What
        // is asserted is the guard's answer on that same record: the verb refuses
        // a scope only when this returns `Some`, and it returns `None`.
        assert!(
            crate::governors::seat_held("run", &store.governors()).is_none(),
            "which is what stops the verb refusing the process this pass just launched: {:?}",
            store.governors()["run"]
        );
        let _ = std::fs::remove_dir_all(&store.root);
    }

    /// **The other side of the same agreement, and the case that would be
    /// expensive to get wrong the other way**: a record with a real pane *is*
    /// occupied, by both readers, so the verb still refuses and this pass still
    /// leaves it alone.
    #[test]
    fn a_record_naming_a_pane_is_a_seat_and_neither_reader_disagrees() {
        let (_env, store) = in_flight("seat-pane");
        seated(&store, "run", "compound", "cpd-9", "", "");
        assert!(crate::governors::seat_held("run", &store.governors()).is_some());

        a_pass(&store, &Fake::empty());
        assert!(
            !reseated().contains(&"run".to_string()),
            "a pane with nobody answering it is not vacant: {:?}",
            reseated()
        );
        let _ = std::fs::remove_dir_all(&store.root);
    }

    /// **A seat a person stood down stays down, and the test is the one the row was
/// closed over.** Ed decided on 2026-10-05 that `tooling` should be closed, the
/// governor ran `wsp govern tooling --clear`, and the reconciler put `cpd-275`
/// back two ticks later — because `--clear` and `reconcile`'s own vacate left the
/// *same record*, so a position somebody had deliberately left empty read exactly
/// like a governor that had died.
///
/// A scope with **held items** and no running list, because that is `tooling`'s
/// shape and it is the trigger the first version leaned on hardest: the backlog
/// alone was enough to bring the seat back.
#[test]
fn a_seat_a_person_stood_down_is_never_reseated_however_much_is_held_for_it() {
    let (_env, store) = in_flight("seat-stood");
    seated(&store, "run", "w1", "cpd-1", "", "");
    held_for(&store, "run", 7);
    // What `--clear` leaves: the occupancy dropped, the way back kept, and now the
    // sentence that says a person meant it.
    crate::governors::vacate(&store, "run");
    crate::governors::mark_stood_down(&store, "run");

    let gone = Fake::new(&[("cpd-1", Some(State::Gone))]);
    for _ in 0..(EMPTY_TICKS + 2) {
        a_pass(&store, &gone);
    }

    assert!(reseated().is_empty(), "a decision is not a vacancy to be repaired: {:?}", reseated());
    let rec = &store.governors()["run"];
    assert_eq!(
        crate::governors::vacancy(&store.governors(), "run").unseated,
        0,
        "and it is not counted towards a threshold it will never cross: {rec}"
    );
    assert!(
        !stamped().iter().any(|l| l.contains("the seat reads")),
        "and cycle.log says nothing, because silence is the correct report for it: {:?}",
        stamped()
    );
    let _ = std::fs::remove_dir_all(&store.root);
}

/// **The primary interface is never refilled by the daemon** (`wsp-279`), however
/// much is held for it: it is filled when the person presses Chat or runs `wsp
/// spawn --primary`, and what was said to it while it was empty waits for that.
/// The backlog trigger is the one that would reach it — a `--tell` to an empty
/// seat — so that is the shape tested.
#[test]
fn the_primary_seat_is_never_reseated_by_the_daemon_however_much_is_held_for_it() {
    // No list at all: a running list's own unfilled post would be seated on
    // the first pass, and is not what this is about.
    let (_env, store) = scratch("seat-primary");
    seated(&store, crate::governors::PRIMARY, "cpd-1", "cpd-1", "", "");
    held_for(&store, crate::governors::PRIMARY, 3);
    crate::governors::vacate(&store, crate::governors::PRIMARY);

    let gone = Fake::new(&[("cpd-1", Some(State::Gone))]);
    for _ in 0..(EMPTY_TICKS + 2) {
        a_pass(&store, &gone);
    }

    let seated_by_a_tick = reseated();
    assert!(seated_by_a_tick.is_empty(), "filled on demand, never by a tick: {seated_by_a_tick:?}");
    assert!(!will_seat(&store, crate::governors::PRIMARY), "so `--status` says nobody is coming");
    let _ = std::fs::remove_dir_all(&store.root);
}

/// **A stand-down survives `reconcile`, which vacates the same record.** Without
/// this the decision lasts until the next dead pane, which on this machine is
/// not long: `vacate` is what the reaper calls on a slot whose workspace backend
/// has closed, so any unrelated project losing its governor would have quietly
/// unseated every stood-down scope in the store on the same pass.
#[test]
fn a_seat_stays_stood_down_through_a_reconcile_that_vacates_it_again() {
    let (_env, store) = in_flight("seat-stood-reap");
    seated(&store, "run", "w1", "cpd-1", "", "");
    crate::governors::mark_stood_down(&store, "run");
    // The reconciler's own empty-the-occupancy, on a record somebody closed.
    crate::governors::vacate(&store, "run");
    assert!(
        crate::governors::stood_at(&store.governors(), "run").is_some(),
        "a vacating that did not fill the seat did not lift the decision: {:?}",
        store.governors()["run"]
    );

    // `Absent`, not `Fake::empty()`: a fake that cannot see the seat declines to
    // act whatever the record says, so this test would pass without the fix and
    // test nothing. The point is that the *record* is what stops it.
    held_for(&store, "run", 3);
    let gone = Absent(vec!["cpd-1".to_string()]);
    for _ in 0..(EMPTY_TICKS + 2) {
        a_pass(&store, &gone);
    }
    assert!(reseated().is_empty(), "{:?}", reseated());
    let _ = std::fs::remove_dir_all(&store.root);
}

/// **The third disagreement between these two readers, and the one that loops.**
/// `tokenhub-spec-sync` at 12:35 on 2026-10-05: its record names `cpd-272` under
/// `last`, that pane is gone, and the daemon counted the vacancy and launched
/// `govern --reseat` — which asked whether the *record* names a pane, said yes,
/// and refused. Once a minute, for ever, with the count climbing to 54 and the
/// seat never filled.
///
/// A record naming a pane that has since died is the **ordinary** shape of the
/// vacancy this row repairs, so a guard that refuses on it refuses on nearly
/// everything. Asserted through the guard's own function rather than through the
/// verb, which needs a backend.
#[test]
fn a_seat_whose_recorded_pane_has_died_is_a_vacancy_the_guard_agrees_with() {
    let (_env, store) = in_flight("seat-died-pane");
    store.set_governor(
        "run",
        serde_json::json!({
            "last": {
                "pane": "cpd-272", "workspace": "cpd-272", "kind": "claude",
                "host": util::hostname(), "since": "2026-10-05T10:09:55Z",
            },
            "vacated": "2026-10-05T10:28:01Z",
        }),
    );
    // The pane it names has gone, which is what `last` is normally for.
    let gone = Fake::new(&[("cpd-272", Some(State::Gone))]);

    a_pass(&store, &gone);
    a_pass(&store, &gone);
    assert_eq!(reseated(), vec!["run".to_string()], "the vacancy is real");

    // And the guard's question, on the record it is about to be handed.
    assert_eq!(
        reading(&store, &gone, "run"),
        Occupancy::Vacant("gone"),
        "so `govern --reseat` opens a pane rather than refusing this post for ever"
    );
    let _ = std::fs::remove_dir_all(&store.root);
}

/// **The other end, and the reason the guard is not simply deleted**: a seat with
/// somebody in it is still refused, so a person running the verb by hand cannot
/// open a second governor behind a live one.
#[test]
fn a_seat_with_somebody_in_it_is_still_refused_by_the_guard() {
    let (_env, store) = in_flight("seat-busy");
    seated(&store, "run", "w1", "cpd-1", "", "");
    let busy = Fake::new(&[("cpd-1", Some(State::Working))]);

    assert_eq!(reading(&store, &busy, "run"), Occupancy::Occupied);
    a_pass(&store, &busy);
    assert!(reseated().is_empty(), "{:?}", reseated());
    let _ = std::fs::remove_dir_all(&store.root);
}

/// **And a machine nobody can be asked about is neither**, which is the refusal
/// the guard inherits from the reconciler for free: opening a pane on a scope
/// whose occupancy is unknown would be a second governor on a run that may well
/// have one.
#[test]
fn a_seat_nobody_can_be_asked_about_is_not_something_the_guard_will_open() {
    let (_env, store) = in_flight("seat-unaskable-guard");
    seated(&store, "run", "w1", "cpd-1", "", "");
    let silent = Fake::new(&[("cpd-1", None)]);

    assert_eq!(reading(&store, &silent, "run"), Occupancy::Unreadable);
    let _ = std::fs::remove_dir_all(&store.root);
}

// ---- 1. a member that is gone ----------------------------------------

    /// A member whose agent has exited: the claim is held, the row is at
    /// `doing`. **One tick puts it back and ends the seat, with no tell**
    /// (`wsp-597`): a session that has ended cannot hear one, and the ten minutes
    /// waited on it were the whole of `compound-985`'s idle.
    #[test]
    fn a_member_whose_agent_exited_is_put_back_in_one_tick_with_no_tell_and_no_wait() {
        let (_env, store) = in_flight("gone");

        tick(&store, &Fake::new(&[("cpd-1", Some(State::Gone))]), &mut Pass::new());

        assert!(member_told().is_empty(), "a gone seat cannot be told");
        assert!(governed().is_empty(), "and nothing is told about a tell that was never sent");
        assert_eq!(ended(), vec!["m-1".to_string()], "the seat is ended on the first tick");
        assert_eq!(store.find_task("m-1").unwrap().status(), Status::Todo, "and the row is where a start can take it");
        let said = stamped();
        assert!(said.iter().any(|l| l.contains("m-1") && l.contains("cannot be told")), "{said:?}");
        assert!(!said.iter().any(|l| l.contains("nothing working on it")), "no tell, so no line about one: {said:?}");
    }

    /// A seat gone is logged once, with what the host knows of how it ended, and
    /// a second one inside five minutes is a burst that names both.
    #[test]
    fn a_gone_seat_is_logged_once_and_a_second_inside_five_minutes_is_a_burst() {
        let (_env, store) = scratch("gone-burst");
        member(&store, "m-1", Status::Doing);
        member(&store, "m-2", Status::Doing);
        list(&store, &["m-1", "m-2"], "claude");
        claim(&store, "m-1", "cpd-1");
        claim(&store, "m-2", "cpd-2");

        tick(&store, &Fake::new(&[("cpd-1", Some(State::Gone)), ("cpd-2", Some(State::Working))]), &mut Pass::new());
        let first = stamped();
        assert_eq!(first.iter().filter(|l| l.contains("m-1 (cpd-1) reads gone — how it ended")).count(), 1, "{first:?}");
        assert!(first.iter().any(|l| l.contains("exit status and signal")), "{first:?}");
        assert!(!first.iter().any(|l| l.starts_with("burst:")), "one seat is not a burst: {first:?}");

        tick(&store, &Fake::new(&[("cpd-1", Some(State::Gone)), ("cpd-2", Some(State::Gone))]), &mut Pass::new());
        let second = stamped();
        assert_eq!(second.iter().filter(|l| l.contains("m-1 (cpd-1) reads gone — how it ended")).count(), 0, "once per seat: {second:?}");
        let burst: Vec<_> = second.iter().filter(|l| l.starts_with("burst:")).collect();
        assert_eq!(burst.len(), 1, "{second:?}");
        assert!(burst[0].contains("m-1 (cpd-1)") && burst[0].contains("m-2 (cpd-2)"), "both seats named: {}", burst[0]);
    }

    /// A tick that finds a member idle still tells it first; only a gone seat
    /// skips the tell.
    #[test]
    fn an_idle_member_still_gets_the_tell_first() {
        let (_env, store) = in_flight("idle-first");
        tick(&store, &Fake::new(&[("cpd-1", Some(State::Idle))]), &mut Pass::new());
        assert_eq!(member_told().len(), 1, "an idle seat can hear, and is told first");
        assert!(ended().is_empty(), "told, not ended");
    }

    /// An agent sitting at a prompt with its row at `doing` is not gone — it is
    /// working between turns, and ending it would be the reconciler breaking a
    /// run that is going. This is the distinction the whole repair turns on.
    #[test]
    fn an_agent_at_a_prompt_is_left_alone_until_the_row_has_been_doing_too_long() {
        let (_env, store) = in_flight("prompt");
        let seats = Fake::new(&[("cpd-1", Some(State::Idle))]);

        tick(&store, &seats, &mut Pass::new());
        assert_eq!(member_told().len(), 1, "at a prompt with nothing done, it is told once");
        assert!(ended().is_empty());

        tick(&store, &seats, &mut Pass::new());
        assert!(ended().is_empty(), "and left alone while it may still be thinking");

        age_the_notice(&store, "m-1");
        tick(&store, &seats, &mut Pass::new());
        assert_eq!(ended(), vec!["m-1".to_string()], "past the threshold, it is ended");
    }

    /// An agent mid-turn is nobody's business, and a seat nobody can answer for
    /// is not a dead agent. Both must read as "leave it alone": the first
    /// because the run is working, the second because the reconciler would be
    /// ending every seat on a machine whose backend is not answering — the
    /// repair firing hardest exactly where it can least see.
    #[test]
    fn a_working_agent_and_a_seat_nobody_can_answer_for_are_both_left_alone() {
        for (tag, answer) in [("busy", Some(State::Working)), ("blind", None)] {
            let (_env, store) = in_flight(tag);
            tick(&store, &Fake::new(&[("cpd-1", answer)]), &mut Pass::new());
            assert!(member_told().is_empty(), "`{tag}`: nobody is told");
            assert!(ended().is_empty(), "`{tag}`: nobody is ended");
            assert!(governed().is_empty(), "`{tag}`: and nothing is invented about the run");
        }
    }

    // ---- a turn that ended wanting somebody: wsp-606 ----------------------

    /// A [`Fake`] whose seats' last turn ended at `stop` seconds ago with
    /// `words` on it, `denied` or not.
    pub struct Stopped(Fake, i64, &'static str, bool);

    impl Seats for Stopped {
        fn state(&self, seat: &str) -> Option<State> {
            self.0.state(seat)
        }
        fn turn_end(&self, _seat: &str) -> Option<crate::waiting::TurnEnd> {
            Some(crate::waiting::TurnEnd {
                at: util::epoch_secs() - self.1,
                words: crate::waiting::last_words(self.2),
                denied: self.3,
            })
        }
    }

    /// The row's start, `ago` seconds back, as the run writes it.
    pub fn started(store: &Store, id: &str, ago: i64) {
        let mut t = store.find_task(id).unwrap();
        let log = t.section("Log").unwrap_or_default();
        let line = format!("- {} {} spawned cpd-1", util::iso_at(util::epoch_secs() - ago), crate::cycle::STARTED_BY);
        let body = format!("## Log\n\n{}{line}\n", if log.trim().is_empty() { String::new() } else { format!("{}\n", log.trim_end()) });
        crate::model::set_section_in(&mut t.body, "Log", &body);
        store.save_task(&t).unwrap();
    }

    pub fn raised_texts(store: &Store) -> Vec<String> {
        crate::message::raised(store).into_iter().map(|m| m.text).collect()
    }

    /// `compounding-447`, as a test: a member's turn ends on "stopping here for
    /// your decision" thirty seconds in, and the list has no governor. **One
    /// tick raises it to the person with its last words, and once**; the push
    /// is not due, because the seat went idle thirty seconds ago.
    #[test]
    fn a_turn_that_ends_on_a_question_is_raised_to_the_person_within_one_tick_when_no_governor_is_seated() {
        let (_env, store) = in_flight("turn-asks");
        started(&store, "m-1", 40);
        let seats = Stopped(Fake::new(&[("cpd-1", Some(State::Idle))]), 30, "⏺ The checkout was not run.\n\nShall I revert the two screenshots, or leave them?", false);
        tick(&store, &seats, &mut Pass::new());
        let raised = raised_texts(&store);
        assert_eq!(raised.len(), 1, "raised at once: {raised:?}");
        assert!(raised[0].contains("m-1 (cpd-1) ended its turn asking for something"), "{}", raised[0]);
        assert!(raised[0].contains("\"Shall I revert the two screenshots, or leave them?\""), "its last words: {}", raised[0]);
        assert!(governed().is_empty(), "no governor is seated, so none is told");
        assert!(member_told().is_empty(), "the push is measured from the stop, thirty seconds ago");

        tick(&store, &seats, &mut Pass::new());
        assert_eq!(raised_texts(&store).len(), 1, "one stop is raised once");
        assert!(ended().is_empty());
    }

    /// The same, for a turn that had a call denied and ended on no question at
    /// all, on a list whose governor is seated: **the governor is told, and the
    /// person is not asked**.
    #[test]
    fn a_turn_with_a_denied_call_is_raised_to_the_seated_governor_within_one_tick() {
        let (_env, store) = in_flight("turn-denied");
        seated(&store, "run", "w1", "cpd-9", "", "");
        started(&store, "m-1", 40);
        let seats = Stopped(Fake::new(&[("cpd-1", Some(State::Idle))]), 30, "⏺ The one step that would clear the block was denied, so I'm stopping here.", true);
        tick(&store, &seats, &mut Pass::new());
        let heard = governed();
        let raised: Vec<&String> = heard.iter().filter(|l| l.contains("ended its turn")).collect();
        assert_eq!(raised.len(), 1, "{heard:?}");
        assert!(raised[0].contains("after a call it made was denied"), "{}", raised[0]);
        assert!(raised[0].contains("so I'm stopping here."), "{}", raised[0]);
        assert!(raised_texts(&store).is_empty(), "the governor has it, not the person");
        assert!(row_log(&store, "m-1").contains(TURN_RAISED), "the row says it was raised");
    }

    /// A [`Fake`] whose seats' last turn ended at the epoch `at`, on quiet
    /// words: a stop that stays one stop however many ticks read it.
    pub struct StopAt(Fake, i64);

    impl Seats for StopAt {
        fn state(&self, seat: &str) -> Option<State> {
            self.0.state(seat)
        }
        fn turn_end(&self, _seat: &str) -> Option<crate::waiting::TurnEnd> {
            Some(crate::waiting::TurnEnd { at: self.1, words: crate::waiting::last_words("⏺ Committed the fix and ran the checks."), denied: false })
        }
    }

    pub fn told_m1() -> Vec<String> {
        member_told().into_iter().filter(|(id, _)| id == "m-1").map(|(_, t)| t).collect()
    }

    /// **A turn that stops wanting nobody, with no exit accepted, is told at
    /// its stop what is missing** (`wsp-616`) — within one tick, once per
    /// stop, naming `$WSP_EXIT` and `wsp submit` — and the told seat is still
    /// ended a window after the first tell, as before.
    #[test]
    fn an_idle_member_with_no_exit_is_told_at_its_stop_once_per_stop_and_still_ended_a_window_after_the_first_tell() {
        let (_env, store) = in_flight("turn-quiet");
        started(&store, "m-1", STALLED_AFTER + 120);
        let now = util::epoch_secs();
        let first = StopAt(Fake::new(&[("cpd-1", Some(State::Idle))]), now - 30);
        tick(&store, &first, &mut Pass::new());
        let told = told_m1();
        assert_eq!(told.len(), 1, "told on the tick that reads the stop: {told:?}");
        assert!(told[0].contains("no exit at") && told[0].contains("$WSP_EXIT"), "names what is missing: {}", told[0]);
        assert!(told[0].contains("`wsp submit m-1`"), "and the one command: {}", told[0]);
        assert!(raised_texts(&store).is_empty(), "a quiet turn is told, not raised");

        tick(&store, &first, &mut Pass::new());
        assert!(told_m1().is_empty(), "one stop is told once");

        let second = StopAt(Fake::new(&[("cpd-1", Some(State::Idle))]), now - 5);
        tick(&store, &second, &mut Pass::new());
        assert_eq!(told_m1().len(), 1, "a new stop is told again");
        tick(&store, &second, &mut Pass::new());
        assert!(told_m1().is_empty() && ended().is_empty(), "and once; nothing is ended inside the window");

        age_the_notice(&store, "m-1");
        tick(&store, &second, &mut Pass::new());
        assert_eq!(ended(), vec!["m-1".to_string()], "the end-and-restart a window after the first tell stays");
    }

    /// An exit written and refused is told as the dry run refuses it: every
    /// refusal line, then `wsp submit` (`wsp-616`).
    #[test]
    fn a_member_with_a_refused_exit_is_told_its_refusal_lines_at_its_stop() {
        let (_env, store) = in_flight("turn-refused");
        started(&store, "m-1", 120);
        let path = crate::closing::verdict_path(&store, "m-1", crate::closing::Kind::Member);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "summary: half of it\n\nThe API half is in.\n").unwrap();
        let refused = crate::cmd_submit::dry_run(&store, crate::closing::Kind::Member, "m-1", "summary: half of it\n\nThe API half is in.\n").unwrap_err();
        assert!(!refused.is_empty());
        tick(&store, &StopAt(Fake::new(&[("cpd-1", Some(State::Idle))]), util::epoch_secs() - 10), &mut Pass::new());
        let told = told_m1();
        assert_eq!(told.len(), 1, "{told:?}");
        assert!(told[0].contains("is refused as it stands"), "{}", told[0]);
        for line in &refused {
            assert!(told[0].contains(line.as_str()), "the refusal line `{line}` is in the tell: {}", told[0]);
        }
        assert!(told[0].contains("`wsp submit m-1`"), "{}", told[0]);
    }

    /// And the other way: a seat that idles thirty seconds after its start is
    /// not pushed at nine and a half minutes after its start's clock, but a
    /// window after its stop — the stop never reads earlier than the start.
    #[test]
    fn a_stop_older_than_the_start_is_measured_from_the_start() {
        let (_env, store) = in_flight("turn-stale-stop");
        started(&store, "m-1", 60);
        tick(&store, &Stopped(Fake::new(&[("cpd-1", Some(State::Idle))]), STALLED_AFTER * 3, "⏺ done.", false), &mut Pass::new());
        assert!(member_told().is_empty(), "a stop from before this agent started is not its idle");
    }

    // ---- a seat waiting on somebody: wsp-172 -------------------------------

    /// An open question from `pane` about `task`, as `wsp ask` writes one.
    pub fn ask(store: &Store, pane: &str, task: &str) -> String {
        let q = crate::message::Message::question(
            crate::message::Party::pane(pane, ""),
            crate::message::Kind::Note,
            "which way?",
            crate::message::Waiting::new(pane, task),
        )
        .about(crate::message::About::Task(task.into()));
        store.save_message(&q).unwrap();
        q.id
    }

    /// `cpd-254`, 2026-10-05, as a test. An opencode member was told at 23:35
    /// while it read idle, then stopped on opencode's permission prompt; at
    /// 07:54 the reconciler read the told-mark as past its threshold and ended
    /// it. A seat on a prompt is waiting on a person, and **one tick neither
    /// tells it nor ends it, and says why** — once, however long it waits.
    #[test]
    fn an_opencode_member_on_its_permission_prompt_past_the_threshold_is_neither_told_nor_ended() {
        let (_env, store) = scratch("prompt-night");
        member(&store, "m-1", Status::Doing);
        list(&store, &["m-1"], "opencode");
        claim(&store, "m-1", "cpd-1");
        tick(&store, &Fake::new(&[("cpd-1", Some(State::Idle))]), &mut Pass::new());
        assert_eq!(member_told().len(), 1, "told once while it read idle");
        let _ = governed();
        age_the_notice(&store, "m-1");

        let prompt = Fake::new(&[("cpd-1", Some(State::Blocked))]);
        for _ in 0..3 {
            tick(&store, &prompt, &mut Pass::new());
        }
        assert!(member_told().is_empty(), "a sentence typed at the dialog selects an answer nobody chose");
        assert!(ended().is_empty(), "the turn the person was asked about is not thrown away");
        let said = stamped();
        let why: Vec<&String> = said.iter().filter(|l| l.contains("not told and not ended")).collect();
        assert_eq!(why.len(), 1, "said once, not once a minute all night: {said:?}");
        assert!(why[0].contains("prompt only a person can answer"), "{}", why[0]);
        let heard = governed();
        assert_eq!(heard.len(), 1, "and the governor hears it once: {heard:?}");
        assert!(heard[0].contains("m-1 (cpd-1) is stopped on a prompt on its screen"), "raised at once through its route (wsp-616): {}", heard[0]);
        assert_eq!(store.find_task("m-1").unwrap().status(), Status::Doing, "the row is not put back either");
    }

    /// The other kind of waiting: an agent that ran `wsp ask` and is sitting at
    /// its prompt for the answer. Its screen says `idle`, and it is not.
    #[test]
    fn a_member_waiting_on_its_own_question_past_the_threshold_is_neither_told_nor_ended() {
        let (_env, store) = in_flight("asked");
        let idle = Fake::new(&[("cpd-1", Some(State::Idle))]);
        tick(&store, &idle, &mut Pass::new());
        assert_eq!(member_told().len(), 1);
        age_the_notice(&store, "m-1");
        let q = ask(&store, "cpd-1", "m-1");

        tick(&store, &idle, &mut Pass::new());
        tick(&store, &idle, &mut Pass::new());
        assert!(member_told().is_empty(), "telling it would talk over the answer it is waiting for");
        assert!(ended().is_empty());
        let said = stamped();
        assert!(
            said.iter().any(|l| l.contains("not told and not ended") && l.contains(&q)),
            "the log names the question it is waiting on: {said:?}"
        );
    }

    /// A [`Fake`] whose agent at `.1` has a shell of its own running.
    pub struct Shelled(Fake, &'static str, &'static str);

    impl Seats for Shelled {
        fn state(&self, seat: &str) -> Option<State> {
            self.0.state(seat)
        }
        fn shells(&self, seats: &[&str]) -> crate::waiting::Shells {
            match seats.contains(&self.1) {
                true => crate::waiting::Shells::one(self.1, 1),
                false => Default::default(),
            }
        }
        fn last_words(&self, _seat: &str) -> Option<crate::waiting::Words> {
            crate::waiting::last_words(self.2)
        }
    }

    /// `wsp-214`, as a test: `wsp-210`'s member landed, started its release
    /// verify in the background and stopped, and the run told it to finish and
    /// raised it to the governor. **A member idle on its own shell is neither
    /// told nor ended, and nobody is told about it** — the row gets the line
    /// that restarts its clock, and when the shell is done and it is idle with
    /// nothing running, it is told as any other.
    #[test]
    fn a_member_idle_on_its_own_background_shell_is_held_and_nobody_is_told() {
        let (_env, store) = in_flight("shelled");
        let verifying = Shelled(Fake::new(&[("cpd-1", Some(State::Idle))]), "cpd-1", "⏺ Started the verify in the background; it wakes me when it ends.\n\n╭──────╮\n│ >    │\n╰──────╯\n  1 shell still running");
        for _ in 0..3 {
            tick(&store, &verifying, &mut Pass::new());
        }
        assert!(member_told().is_empty(), "the shell wakes it; a sentence would start a turn it did not need");
        let heard = governed();
        assert_eq!(heard.len(), 1, "the turn's end is said once, and only as a line: {heard:?}");
        assert!(heard[0].contains("turn over, waiting on its own"), "{}", heard[0]);
        assert!(heard[0].contains("its last words: \"Started the verify in the background; it wakes me when it ends.\""), "{}", heard[0]);
        assert!(!heard[0].contains("no ask is raised"), "nothing to ask, no ask shown: {}", heard[0]);
        assert!(ended().is_empty());
        let said: Vec<String> = stamped().into_iter().filter(|l| l.contains("not told and not ended")).collect();
        assert_eq!(said.len(), 1, "said once: {said:?}");
        assert!(said[0].contains("a shell of its own"), "{}", said[0]);
        let log = store.find_task("m-1").unwrap().section("Log").unwrap_or_default();
        assert!(log.contains(WAITING), "the row says why, and that line restarts its clock: {log}");

        // The verify is done and the agent stopped again with nothing running.
        tick(&store, &Fake::new(&[("cpd-1", Some(State::Idle))]), &mut Pass::new());
        assert_eq!(member_told().len(), 1, "now it is told, and not ended on any earlier mark");
        assert!(ended().is_empty());
    }

    /// Every stamp in a member's `## Log` set to long ago: the fake clock that
    /// puts every window the repair reads behind it.
    pub fn age_the_log(store: &Store, id: &str) {
        let mut t = store.find_task(id).unwrap();
        let log = t.section("Log").unwrap_or_default();
        let aged: Vec<String> =
            log.lines()
                .map(|l| match l.strip_prefix("- ").and_then(|r| r.split_once(' ')) {
                    Some((_, rest)) => format!("- 2026-01-01T00:00:00Z {rest}"),
                    None => l.to_string(),
                })
                .collect();
        crate::model::set_section_in(&mut t.body, "Log", &format!("## Log\n\n{}\n", aged.join("\n")));
        store.save_task(&t).unwrap();
    }

    /// `compound-react-041`, as a test: `compound-react-024`'s seat was held on
    /// its own shell at 21:56:42 and told "finish, land and review" at 21:57:42
    /// with the shell still running. **While the seat has a shell of its own,
    /// no tick tells it or ends it, however far the clock moves**, and the
    /// hold's `cycle.log` line is never followed by "telling it" for the seat.
    #[test]
    fn a_member_waiting_on_its_own_shell_is_not_told_or_ended_on_any_later_tick() {
        let (_env, store) = in_flight("shell-held-long");
        let waiting = Shelled(Fake::new(&[("cpd-1", Some(State::Idle))]), "cpd-1", "⏺ The test run wakes me when it ends.");
        for _ in 0..6 {
            tick(&store, &waiting, &mut Pass::new());
            age_the_log(&store, "m-1");
        }
        assert!(member_told().is_empty(), "never told while its shell runs");
        assert!(ended().is_empty(), "never ended while its shell runs");
        let said = stamped();
        let hold = said.iter().position(|l| l.contains("not told and not ended")).expect("the hold is said");
        assert!(!said[hold..].iter().any(|l| l.contains("telling it") || l.contains("ending it")), "{said:?}");
        assert!(!row_log(&store, "m-1").contains(NOTICED), "{}", row_log(&store, "m-1"));
    }

    /// `compound-react-041`: the shell has ended and the seat is idle. **It is
    /// told, ended only a window ([`STALLED_AFTER`]) after the tell — and a tree
    /// with uncommitted paths blocks the end and asks first**, once, until the
    /// tree is clean.
    #[test]
    fn a_member_whose_shell_ended_is_told_then_ended_after_the_window_unless_its_tree_is_uncommitted() {
        let (env, store) = in_flight("shell-ended");
        let tree = env.path("m-1");
        std::fs::create_dir_all(&tree).unwrap();
        git_in(&tree, &["init", "--quiet", "-b", "m-1"]);
        git_in(&tree, &["commit", "--quiet", "--allow-empty", "-m", "start"]);
        store.set_claim("m-1", serde_json::json!({ "workspace": "cpd-1", "cwd": tree.display().to_string() }));
        let waiting = Shelled(Fake::new(&[("cpd-1", Some(State::Idle))]), "cpd-1", "");
        tick(&store, &waiting, &mut Pass::new());
        age_the_log(&store, "m-1");
        let idle = Fake::new(&[("cpd-1", Some(State::Idle))]);

        // The shell ends: told, and not ended inside the window.
        tick(&store, &idle, &mut Pass::new());
        assert_eq!(member_told().len(), 1, "told once its shell has ended");
        tick(&store, &idle, &mut Pass::new());
        assert!(ended().is_empty(), "not ended inside the window");

        // Past the window, with seven uncommitted paths: asked, not ended.
        for i in 0..7 {
            std::fs::write(tree.join(format!("probe-{i}.rs")), "fn probe() {}\n").unwrap();
        }
        age_the_notice(&store, "m-1");
        for _ in 0..3 {
            tick(&store, &idle, &mut Pass::new());
        }
        assert!(ended().is_empty(), "uncommitted work blocks the end");
        assert_eq!(store.find_task("m-1").unwrap().status(), Status::Doing, "and the row is not put back");
        let raised = raised_texts(&store);
        assert_eq!(raised.len(), 1, "asked once, of the person (no governor is seated): {raised:?}");
        assert!(raised[0].contains("7 uncommitted path(s)") && raised[0].contains("does not end it"), "{}", raised[0]);
        assert!(stamped().iter().any(|l| l.contains("not ending it; asked the person first")), "{:?}", stamped());

        // The ask is a question the seat waits on: held, with no ceiling, until
        // it is answered — then told afresh, and ended a window later once its
        // tree is clean, as before.
        let q = crate::message::raised(&store).into_iter().find(|m| m.text.contains("does not end it")).unwrap();
        assert_eq!(crate::cmd_message::answer(&store, &crate::base::args::Args::synth("answer", &[q.id.as_str(), "commit them, then end it"], &[])), 0);
        git_in(&tree, &["add", "."]);
        git_in(&tree, &["commit", "--quiet", "-m", "the probes"]);
        let _ = member_told();
        tick(&store, &idle, &mut Pass::new());
        assert!(ended().is_empty(), "the wait clears the told-mark: told again first");
        age_the_notice(&store, "m-1");
        tick(&store, &idle, &mut Pass::new());
        assert_eq!(ended(), vec!["m-1".to_string()], "a clean tree past the window is ended: {:?}", stamped());
        assert_eq!(store.find_task("m-1").unwrap().status(), Status::Todo);
    }

    /// `wsp-581`: agent-029 started its release verify, ended its turn on "What
    /// I need: either despawn both seats yourself … or tell me to", and raised
    /// nothing. **The line the governor gets says the turn is over, quotes the
    /// last paragraph, and says it is a request nobody raised.**
    #[test]
    fn a_held_member_whose_last_words_ask_for_something_has_that_said_as_an_unraised_ask() {
        let (_env, store) = in_flight("unraised");
        let seat = Shelled(
            Fake::new(&[("cpd-1", Some(State::Idle))]),
            "cpd-1",
            "⏺ Step 1 is shipped.\n\n⏺ What I need: either despawn both seats yourself (wsp despawn demos-003), or tell me to.\n\n╭──╮\n│ > │\n╰──╯\n  ⏵⏵ bypass permissions on · 1 shell still running",
        );
        tick(&store, &seat, &mut Pass::new());
        tick(&store, &seat, &mut Pass::new());
        let heard = governed();
        assert_eq!(heard.len(), 1, "once: {heard:?}");
        assert!(heard[0].contains("turn over, waiting on its own"), "{}", heard[0]);
        assert!(heard[0].contains("What I need: either despawn both seats yourself"), "the final paragraph only: {}", heard[0]);
        assert!(!heard[0].contains("Step 1 is shipped"), "{}", heard[0]);
        assert!(heard[0].contains("an unraised ask"), "{}", heard[0]);
        assert!(member_told().is_empty() && ended().is_empty(), "a prompt for a judge, not a block or a tell");
        assert_eq!(store.find_task("m-1").unwrap().status(), Status::Doing);
    }

    /// A seat that *was* waiting and is idle again — the prompt answered — is
    /// told before it can be ended. Whatever it was told before it waited is not
    /// a reason to end it after, because it was not stalled while it waited.
    #[test]
    fn a_member_whose_prompt_is_answered_is_told_again_before_it_can_be_ended() {
        let (_env, store) = in_flight("answered");
        let idle = Fake::new(&[("cpd-1", Some(State::Idle))]);
        tick(&store, &idle, &mut Pass::new());
        age_the_notice(&store, "m-1");
        tick(&store, &Fake::new(&[("cpd-1", Some(State::Blocked))]), &mut Pass::new());
        let _ = member_told();

        tick(&store, &idle, &mut Pass::new());
        assert!(ended().is_empty(), "the told-mark from before the prompt is spent");
        assert_eq!(member_told().len(), 1, "told afresh, and the threshold starts again");
    }

    /// `wsp-171`'s second and third shapes, live on 2026-10-05 and 06: the
    /// member was ended and started again, and the told-mark its predecessor
    /// earned ended each fresh agent within a minute — for six minutes, until a
    /// hand `hold` and `go`. **An ended member is started again by the tick, and
    /// the repair does not repeat on what it already ended.**
    #[test]
    fn an_ended_member_is_started_again_and_its_fresh_agent_is_not_ended_by_the_old_mark() {
        let (_env, store) = in_flight("restart");
        let idle = Fake::new(&[("cpd-1", Some(State::Idle))]);
        tick(&store, &idle, &mut Pass::new());
        age_the_notice(&store, "m-1");
        tick(&store, &idle, &mut Pass::new());
        assert_eq!(ended(), vec!["m-1".to_string()]);
        assert_eq!(store.find_task("m-1").unwrap().status(), Status::Todo, "put back where a start can take it");
        let _ = stamped();
        // What `wsp despawn` does for real: the claim and the binding go.
        store.clear_claim("m-1");
        store.clear_binding("cpd-1");
        let _ = spawned();

        tick(&store, &Fake::empty(), &mut Pass::new());
        assert!(spawned().iter().any(|(id, _)| id == "m-1"), "the tick starts it again");
        // The fresh agent claims a new seat, and reads `idle` before it has drawn
        // a thing — a blank screen matches no detection rule.
        claim(&store, "m-1", "cpd-2");
        let _ = member_told();
        for _ in 0..3 {
            tick(&store, &Fake::new(&[("cpd-2", Some(State::Idle))]), &mut Pass::new());
        }
        assert!(ended().is_empty(), "the predecessor's mark does not end the successor");
        assert!(member_told().is_empty(), "nor is a start minutes old told to finish");
        let endings = stamped().iter().filter(|l| l.contains("ending it, and the run starts it again")).count();
        assert_eq!(endings, 0, "and nothing repeats the ending it already did");
    }

    /// `wsp-194`, the `cpd-333` case: an agent put on the row **by hand** writes
    /// `claimed by pane …` and never `started by wsp:`, and it was ended on its
    /// predecessor's told-mark the first time it read idle. A claim is a fresh
    /// start: no tell and no ending inside the threshold, and past it the new
    /// agent is told first, not ended.
    #[test]
    fn a_hand_claim_on_a_new_seat_is_a_fresh_start_and_not_ended_on_the_old_mark() {
        let (_env, store) = in_flight("handclaim");
        tick(&store, &Fake::new(&[("cpd-1", Some(State::Idle))]), &mut Pass::new());
        assert_eq!(member_told().len(), 1, "the first agent is told");
        age_the_notice(&store, "m-1");

        // A person places a new agent on the row, in a new seat.
        store.clear_binding("cpd-1");
        claim(&store, "m-1", "cpd-2");
        let mut t = store.find_task("m-1").unwrap();
        crate::log::note(&store, &mut t, "claimed by pane cpd-2").unwrap();
        let _ = stamped();

        let fresh = Fake::new(&[("cpd-2", Some(State::Idle))]);
        for _ in 0..3 {
            tick(&store, &fresh, &mut Pass::new());
        }
        assert!(ended().is_empty(), "the predecessor's mark does not end the agent a person placed");
        assert!(member_told().is_empty(), "and a claim minutes old is not told to finish");
        assert!(!stamped().iter().any(|l| l.contains("ending it")));

        // Past the threshold the new agent is told, once, and not ended.
        let mut t = store.find_task("m-1").unwrap();
        let log = t.section("Log").unwrap_or_default();
        let aged: Vec<String> = log
            .lines()
            .map(|l| if l.contains("claimed by pane cpd-2") { format!("- 2026-01-01T00:00:00Z{}", &l[10..]) } else { l.to_string() })
            .collect();
        crate::model::set_section_in(&mut t.body, "Log", &format!("## Log\n\n{}\n", aged.join("\n")));
        store.save_task(&t).unwrap();
        tick(&store, &fresh, &mut Pass::new());
        assert_eq!(member_told().len(), 1, "told afresh once its own threshold has passed");
        assert!(ended().is_empty(), "and told before it can be ended");
    }

    /// `wsp-171`'s second half: before an agent is ended, for whatever reason,
    /// the uncommitted work in its tree is said — in `cycle.log` and on the row
    /// the restart is briefed from.
    #[test]
    fn ending_a_member_with_uncommitted_work_says_so_in_cycle_log_and_on_its_row() {
        let (env, store) = scratch("dirty");
        let tree = env.path("m-1");
        std::fs::create_dir_all(&tree).unwrap();
        git_in(&tree, &["init", "--quiet", "-b", "m-1"]);
        std::fs::write(tree.join("eight-hours.rs"), "fn work() {}\n").unwrap();
        member(&store, "m-1", Status::Doing);
        store.set_claim("m-1", serde_json::json!({ "workspace": "cpd-1", "cwd": tree.display().to_string() }));

        crate::cycle::despawn(&store, "m-1");
        assert!(
            stamped().iter().any(|l| l.contains("ending m-1 with 1 uncommitted path")),
            "{:?}",
            stamped()
        );
        assert!(row_log(&store, "m-1").contains("ended with 1 uncommitted path"), "{}", row_log(&store, "m-1"));
        assert_eq!(ended(), vec!["m-1".to_string()], "and it is still ended — saying is not refusing");
    }

    /// A claim whose pane is gone with nothing to rebuild the binding from: said,
    /// and never respawned on, because there is no seat to end and the tree may
    /// be somebody's.
    #[test]
    fn a_claim_with_no_seat_bound_to_it_is_said_and_left_alone() {
        let (_env, store) = scratch("unbound");
        member(&store, "m-1", Status::Doing);
        list(&store, &["m-1"], "claude");
        store.set_claim("m-1", serde_json::json!({ "workspace": "cpd-9" }));

        tick(&store, &Fake::empty(), &mut Pass::new());
        assert!(stamped().iter().any(|l| l.contains("no seat is bound to it")), "{:?}", stamped());
        assert!(member_told().is_empty() && ended().is_empty());
    }

    /// A group its list runs by hand has a governor reading its own reviews.
    /// Respawning its members would be a second governor nobody asked for, so
    /// the pass steps over the whole group.
    ///
    /// **And this fixture has no governor at all**, which is why the log line the
    /// seat repair leaves is not asserted empty here: seating a governor for a
    /// hand-run list is `wsp-148`'s other half and it is the right answer — a list
    /// nobody is running is not a list being run by eye — so the line below is
    /// about this pass's *group* repairs, and the seat is somebody else's test
    /// (`a_running_list_with_no_seat_at_all_is_seated_on_the_first_pass`).
    #[test]
    fn a_hand_run_group_is_left_entirely_alone() {
        let (_env, store) = scratch("hand");
        member(&store, "m-1", Status::Doing);
        list(&store, &["m-1"], "");
        claim(&store, "m-1", "cpd-1");

        tick(&store, &Fake::new(&[("cpd-1", Some(State::Gone))]), &mut Pass::new());
        assert!(member_told().is_empty(), "a governor is reading this group by eye");
        assert!(ended().is_empty());
        assert!(
            !stamped().iter().any(|l| l.contains("m-1")),
            "and nothing is said about the member itself: {:?}",
            stamped()
        );
    }

    /// The tick takes the run's own steps, so a member no verb ever started is
    /// started. This is `wsp-143`'s symptom closed: a spawn that opened a pane
    /// and never claimed left the row where it was, with nothing behind it to
    /// move it on.
    #[test]
    fn a_tick_starts_a_member_no_verb_ever_started() {
        let (_env, store) = scratch("kick");
        member(&store, "m-1", Status::Todo);
        list(&store, &["m-1"], "claude");

        tick(&store, &Fake::empty(), &mut Pass::new());
        assert_eq!(spawned(), vec![("m-1".to_string(), "claude".to_string())]);
    }

        // ---- 2. a start that never claimed ------------------------------------

    /// A start that claimed nothing is taken again once it has had ten minutes,
    /// on the tick rather than on the next event. `wsp-134`'s retake ran only
    /// when some other verb fired, which on a wedged member is never.
    #[test]
    fn a_start_that_never_claimed_is_taken_again_by_a_tick_and_not_before() {
        let (_env, store) = scratch("wedged");
        member(&store, "m-1", Status::Todo);
        list(&store, &["m-1"], "claude");

        tick(&store, &Fake::empty(), &mut Pass::new());
        assert_eq!(spawned().len(), 1, "the first start");

        tick(&store, &Fake::empty(), &mut Pass::new());
        assert!(spawned().is_empty(), "a start in flight is left alone");

        let mut t = store.find_task("m-1").unwrap();
        t.updated = "2026-01-01T00:00:00Z".into();
        store.save_task(&t).unwrap();
        tick(&store, &Fake::empty(), &mut Pass::new());
        assert_eq!(spawned(), vec![("m-1".to_string(), "claude".to_string())], "ten minutes on: taken again");
    }

    // ---- 3. a landing nobody recorded ------------------------------------

    /// tokenhub-022: an agent fast-forwarded the trunk itself, so the member is
    /// at review, its branch is on the trunk, and nothing anywhere said so.
    /// **No verb and one tick**, the landing is recorded on the row naming the
    /// commit, and the run is told.
    #[test]
    fn a_landing_nobody_recorded_is_written_down_with_its_commit_and_told() {
        let (env, store) = scratch("unrecorded");
        let sha = landed_member(&env, &store, false);

        tick(&store, &Fake::empty(), &mut Pass::new());

        assert_eq!(
            key(&store, "m-1"),
            Some(sha.clone()),
            "the row records the commit its work is on — which is what a re-verify is keyed on"
        );
        let gov = governed();
        assert!(gov.iter().any(|g| g.contains(&sha)), "the commit is named to the seat: {gov:?}");
        assert!(stamped().iter().any(|l| l.contains("no land was recorded")), "{:?}", stamped());

        tick(&store, &Fake::empty(), &mut Pass::new());
        assert!(
            row_log(&store, "m-1").matches(LANDED).count() <= 1,
            "the record is the idempotence key, so a second tick finds it and writes nothing"
        );
    }

    /// A row with no commit of its own (a retro): its branch was cut at the
    /// trunk tip and only kept level with it. No land is recorded, and its
    /// verifier is handed no commit.
    #[test]
    fn a_member_that_committed_nothing_records_no_land_and_has_no_commit_to_verify() {
        let (env, store) = scratch("nocommit");
        let repo = repo(&env, &store);
        crate::testkit::repo(&repo);
        git_in(&repo, &["commit", "--quiet", "--allow-empty", "-m", "first"]);
        git_in(&repo, &["checkout", "--quiet", "-b", "m-1"]);
        git_in(&repo, &["checkout", "--quiet", "master"]);
        git_in(&repo, &["commit", "--quiet", "--allow-empty", "-m", "another row's work"]);
        git_in(&repo, &["checkout", "--quiet", "m-1"]);
        git_in(&repo, &["merge", "--quiet", "--ff-only", "master"]);
        git_in(&repo, &["checkout", "--quiet", "master"]);
        let mut t = Task::new("m-1", "m-1");
        t.project = Some("p".into());
        t.set_status(Status::Review);
        store.save_task(&t).unwrap();
        list(&store, &["m-1"], "claude");

        tick(&store, &Fake::empty(), &mut Pass::new());

        let t = store.find_task("m-1").unwrap();
        assert_eq!(commit_of(&t), None, "{}", row_log(&store, "m-1"));
        assert!(crate::check::target(&store, &t, None).is_err(), "no diff to hand a verifier");
        assert!(crate::verifier_packet::build(&store, &t).is_none());
    }

    /// A row whose legs or pieces all had trees of their own has no commit made
    /// on its branch, only the join. Landed by hand, it still records its tip.
    #[test]
    fn a_member_whose_work_arrived_by_a_join_records_its_own_tip() {
        for part in ["m-1.a", "m-1-2"] {
            let (env, store) = scratch("joined");
            let repo = repo(&env, &store);
            crate::testkit::repo(&repo);
            git_in(&repo, &["commit", "--quiet", "--allow-empty", "-m", "first"]);
            git_in(&repo, &["branch", "m-1"]);
            git_in(&repo, &["checkout", "--quiet", "-b", part, "m-1"]);
            git_in(&repo, &["commit", "--quiet", "--allow-empty", "-m", "the part's work"]);
            git_in(&repo, &["checkout", "--quiet", "m-1"]);
            git_in(&repo, &["merge", "--quiet", "--no-edit", part]);
            git_in(&repo, &["branch", "--quiet", "-D", part]);
            git_in(&repo, &["checkout", "--quiet", "master"]);
            git_in(&repo, &["merge", "--quiet", "--ff-only", "m-1"]);
            let sha = git_in(&repo, &["rev-parse", "m-1"]);
            let mut t = Task::new("m-1", "m-1");
            t.project = Some("p".into());
            t.set_status(Status::Review);
            store.save_task(&t).unwrap();
            list(&store, &["m-1"], "claude");

            tick(&store, &Fake::empty(), &mut Pass::new());

            let t = store.find_task("m-1").unwrap();
            assert_eq!(landed(&t), Some(sha), "{part}: {}", row_log(&store, "m-1"));
        }
    }

    /// Two roots: the row's branch in the first is level with its trunk, and its
    /// work is a commit on the second's branch of the same name.
    #[cfg(test)] // `testkit::repo` is engine's dev-dependency
    fn work_in_a_second_repo(env: &util::Isolated, store: &Store) -> (std::path::PathBuf, String) {
        let first = env.path("repo");
        let other = env.path("other");
        for dir in [&first, &other] {
            std::fs::create_dir_all(dir).unwrap();
            crate::testkit::repo(dir);
            git_in(dir, &["commit", "--quiet", "--allow-empty", "-m", &format!("first of {}", dir.display())]);
            git_in(dir, &["branch", "m-1"]);
        }
        let mut p = crate::model::Project::new("p");
        p.roots = vec![first.display().to_string(), other.display().to_string()];
        store.save_project(&p).unwrap();
        git_in(&other, &["checkout", "--quiet", "m-1"]);
        git_in(&other, &["commit", "--quiet", "--allow-empty", "-m", "the member's work"]);
        git_in(&other, &["checkout", "--quiet", "master"]);
        let sha = git_in(&other, &["rev-parse", "m-1"]);
        let mut t = Task::new("m-1", "m-1");
        t.project = Some("p".into());
        t.set_status(Status::Review);
        t.log(&format!("{READY} {sha} on m-1"));
        store.save_task(&t).unwrap();
        list(store, &["m-1"], "claude");
        (other, sha)
    }

    #[test]
    fn a_commit_on_another_repos_branch_is_not_recorded_at_the_first_trunk_and_is_what_is_verified() {
        let (env, store) = scratch("otherrepo");
        let (other, sha) = work_in_a_second_repo(&env, &store);
        let w = store.worklists().remove(0);

        let pos = worklist::position(&store, &w, Reading::Landed);
        assert!(pos.members[0].ready && !pos.members[0].finished(), "{:?}", pos.members);
        unrecorded_landing(&store, &w, 1, &pos);

        let t = store.find_task("m-1").unwrap();
        assert_eq!(landed(&t), None, "{}", row_log(&store, "m-1"));
        let tg = crate::check::target(&store, &t, None).unwrap();
        assert_eq!(tg.sha, sha);
        assert_eq!(tg.repo.canonicalize().unwrap(), other.canonicalize().unwrap());
    }

    #[test]
    fn a_landing_in_a_second_repo_records_that_repos_commit() {
        let (env, store) = scratch("otherlanded");
        let (other, sha) = work_in_a_second_repo(&env, &store);
        git_in(&other, &["merge", "--quiet", "--ff-only", "m-1"]);

        tick(&store, &Fake::empty(), &mut Pass::new());

        let t = store.find_task("m-1").unwrap();
        assert_eq!(landed(&t), Some(sha.clone()), "{}", row_log(&store, "m-1"));
        assert_eq!(crate::check::target(&store, &t, None).unwrap().sha, sha);
    }

    /// A member whose branch is still ahead has no landing to record, and
    /// recording one would invent a commit. This is the guard that keeps the
    /// repair a reading rather than a guess — and the run is told to land it,
    /// which is the useful half of `wsp-142`'s stall.
    #[test]
    fn a_member_whose_branch_is_still_ahead_gets_no_landing_and_is_told_to_land() {
        let (env, store) = scratch("ahead");
        let repo = repo(&env, &store);
        crate::testkit::repo(&repo);
        git_in(&repo, &["commit", "--quiet", "--allow-empty", "-m", "first"]);
        git_in(&repo, &["checkout", "--quiet", "-b", "m-1"]);
        git_in(&repo, &["commit", "--quiet", "--allow-empty", "-m", "work"]);
        git_in(&repo, &["checkout", "--quiet", "master"]);
        let mut t = Task::new("m-1", "m-1");
        t.project = Some("p".into());
        t.set_status(Status::Review);
        store.save_task(&t).unwrap();
        list(&store, &["m-1"], "claude");
        // A seat holds it, so it is the one told (`wsp-338`: a member nothing
        // holds is not ordered to review again).
        claim(&store, "m-1", "cpd-1");

        tick(&store, &Fake::empty(), &mut Pass::new());
        assert!(key(&store, "m-1").is_none(), "there is no landing to record");
        assert!(
            governed().iter().any(|g| g.contains("`wsp submit m-1`") && !g.contains("`wsp land m-1`")),
            "and the run is told to land it instead: {:?}",
            governed()
        );
    }

    // ---- 4. a member `advance` skipped -----------------------------------

    /// `wsp-142`. The member is at review and nothing has been started for it.
    /// Before this row `advance` started nothing and **wrote nothing**, so
    /// `worklist next` read `somewhere it did not record` and the governor went
    /// looking in the wrong record. The repair's whole contract is that it says
    /// so, and this is one tick with no verb producing the sentence.
    #[test]
    fn a_settled_member_nothing_started_for_is_reported_and_the_seat_is_told_once() {
        let (env, store) = scratch("skipped");
        // A branch with the member's commit still on it: settled, and not
        // finished, so the run owes it a `wsp land` and nothing else. Its seat
        // still holds it, so there is somebody to tell (`wsp-338`).
        landed_member(&env, &store, true);
        claim(&store, "m-1", "cpd-1");

        tick(&store, &Fake::empty(), &mut Pass::new());
        // The line in `cycle.log` comes from `cycle::step`, which already said
        // this before the reconciler existed; what is asserted here is that the
        // *seat* is told, once.
        assert!(
            stamped().iter().any(|l| l.contains("m-1 is at review with 1 commit not on master")),
            "the log half is `cycle`'s, not a second writer here: {:?}",
            stamped()
        );
        let gov = governed();
        assert_eq!(gov.len(), 1, "and told: {gov:?}");
        assert!(gov[0].contains("`wsp submit m-1`") && !gov[0].contains("`wsp land m-1`"), "{}", gov[0]);
        // `wsp-226`: and the member, on its own pane, because a governor does
        // not relay and the member is the one who can land.
        let told = member_told();
        assert_eq!(told.len(), 1, "the member is told too: {told:?}");
        assert_eq!(told[0].0, "m-1", "on its own pane: {told:?}");
        assert!(told[0].1.contains("`wsp submit m-1`") && !told[0].1.contains("`wsp land m-1`"), "with the line that moves it: {}", told[0].1);

        // `wsp-338`: said once per reason, in the log as to the seat — a line a
        // minute for the same wait was the retro-8 noise.
        tick(&store, &Fake::empty(), &mut Pass::new());
        assert!(
            !stamped().iter().any(|l| l.contains("m-1 is at")),
            "the log does not say the same wait again: {:?}",
            stamped()
        );
        assert!(governed().is_empty(), "and the seat is not handed the same sentence twice");
        assert!(member_told().is_empty(), "nor the member: once per reason, like the seat");

        // A changed reason is a new sentence, and said again.
        let mut t = store.find_task("m-1").unwrap();
        t.set_status(Status::Done);
        store.save_task(&t).unwrap();
        tick(&store, &Fake::empty(), &mut Pass::new());
        let said: Vec<String> = stamped().into_iter().filter(|l| l.contains("m-1 is at")).collect();
        assert_eq!(said.len(), 1, "{said:?}");
        assert!(said[0].contains("m-1 is at done with 1 commit not on master"), "the status it has: {said:?}");
    }

    /// `wsp-338`, compound-react-040 on retro-8: the seat was released, the row
    /// sat with ten commits off master, and every tick the run (a) wrote two
    /// lines for it, one "at review" and one "at done", each ordering it to
    /// commit and end with `wsp review` again, and (b) told it so through a
    /// `wsp tell` that came back "nothing holds". Nothing holds this one.
    #[test]
    fn a_released_member_at_review_off_the_trunk_is_ordered_once_and_never_told_through_a_seat_it_has_not() {
        let (env, store) = scratch("released");
        landed_member(&env, &store, true);
        let _ = (stamped(), governed(), member_told());

        for n in 0..8 {
            tick(&store, &Fake::empty(), &mut Pass::new());
            let lines: Vec<String> = stamped().into_iter().filter(|l| l.contains("m-1")).collect();
            // One status line per tick at most, and never two that disagree.
            assert!(lines.len() <= 1, "tick {n}: one line for the row, not two: {lines:?}");
            assert!(!lines.iter().any(|l| l.contains("nothing was started for it")), "tick {n}: the repair's twin line is gone: {lines:?}");
            let ordered = lines.iter().filter(|l| l.contains("ends with `wsp submit m-1`")).count();
            assert_eq!(ordered, usize::from(n == 0), "tick {n}: the order is given once: {lines:?}");
            assert!(member_told().is_empty(), "tick {n}: nothing holds m-1, so nothing is sent to it");
            let gov = governed();
            if n == 0 {
                assert_eq!(gov.len(), 1, "{gov:?}");
                assert!(gov[0].contains("nothing holds it") && gov[0].contains("`wsp reopen m-1"), "what is owed instead: {}", gov[0]);
            } else {
                assert!(gov.is_empty(), "tick {n}: told once: {gov:?}");
            }
        }
    }

    /// `wsp-338`'s fourth item: retro-8's cycle.log is already written and
    /// cannot be rebuilt, so this replays compound-react-040's 07:00-07:08 through
    /// the new code. The conditions are its own: at `done`, ten commits not on
    /// master, its seat (cpd-115) released, so nothing holds it; a tick a minute
    /// (07:00:46 … 07:06:54, eight with the next); and at 07:05:53, past the land
    /// grace, the run's `wsp land` refused on a conflict in `deps` behind the
    /// hook's "deps: compound -> …" line. The live window had twenty lines for
    /// the row: two contradicting status lines each tick, two tells, two
    /// not-delivered tells, and a refusal naming no file and no verb. The test
    /// asserts two at most: the status once, and the refusal with its fix.
    #[test]
    fn a_released_member_whose_land_fails_on_deps_is_two_lines_in_eight_ticks_and_the_refusal_names_the_path_and_the_verb() {
        let (env, store) = scratch("releaseddeps");
        landed_member(&env, &store, true);
        let repo = env.path("repo");
        git_in(&repo, &["checkout", "--quiet", "m-1"]);
        for n in 2..=10 {
            git_in(&repo, &["commit", "--quiet", "--allow-empty", "-m", &format!("work {n}")]);
        }
        git_in(&repo, &["checkout", "--quiet", "master"]);
        let mut t = store.find_task("m-1").unwrap();
        t.set_status(Status::Done);
        store.save_task(&t).unwrap();
        // Its seat held it, then was released: no binding is left.
        claim(&store, "m-1", "cpd-115");
        store.clear_binding("cpd-115");
        assert!(store.panes_for_task("m-1").is_empty(), "nothing holds m-1");
        let _ = (stamped(), governed(), member_told(), landed_for());
        // The refusal `wsp land --for-run` gives now for retro-8's conflict.
        LAND_FAILS.with(|f| *f.borrow_mut() = Some(
            "wsp: the rebase onto master does not apply cleanly: conflict in deps\n\
             wsp: the rebase was aborted and ~/src/compound-react/.worktrees/m-1 is as it was. To clear it, in ~/src/compound-react/.worktrees/m-1: \
             `git rebase master`, resolve deps, `git rebase --continue`\n\
             git said: CONFLICT (content): Merge conflict in deps".into()
        ));
        let mut lines = Vec::new();
        for n in 0..8 {
            if n == 5 {
                // Five minutes on: the notice is past the grace.
                let mut t = store.find_task("m-1").unwrap();
                let log = t.section("Log").unwrap_or_default();
                let aged: Vec<String> = log
                    .lines()
                    .map(|l| if l.contains(WHY_NOT) { format!("- {}{}", util::iso_at(util::epoch_secs() - LAND_GRACE - 60), &l[22..]) } else { l.to_string() })
                    .collect();
                crate::model::set_section_in(&mut t.body, "Log", &format!("## Log\n\n{}\n", aged.join("\n")));
                store.save_task(&t).unwrap();
            }
            tick(&store, &Fake::empty(), &mut Pass::new());
            lines.extend(stamped().into_iter().filter(|l| l.contains("m-1")));
        }
        LAND_FAILS.with(|f| *f.borrow_mut() = None);
        assert_eq!(landed_for(), vec!["m-1".to_string()], "the land is tried once, not each minute");
        assert!(member_told().is_empty(), "nothing holds m-1: no tell, so no not-delivered line");
        assert!(lines.len() <= 2, "no more than two lines for the row in eight ticks: {lines:#?}");
        let status: Vec<&String> = lines.iter().filter(|l| l.contains("so it has no verifier yet")).collect();
        assert_eq!(status.len(), 1, "the status once: {lines:#?}");
        assert!(status[0].contains("m-1 is at done with 10 commits not on master"), "the one state it has: {}", status[0]);
        assert!(!lines.iter().any(|l| l.contains("is at review")), "never a second, contradicting state: {lines:#?}");
        assert!(lines.iter().filter(|l| l.contains("ends with `wsp submit m-1`")).count() <= 1, "the order at most once");
        let gov = governed();
        assert_eq!(gov.len(), 2, "the seat told twice in all, no seat and the refusal: {gov:#?}");
        let refused = lines.iter().find(|l| l.contains("could not land it")).expect("the refusal is logged");
        assert!(refused.contains("conflict in deps"), "the path: {refused}");
        assert!(refused.contains("resolve deps") && refused.contains("`wsp land m-1`") && refused.contains("`wsp reopen m-1"), "the verbs: {refused}");
    }

    #[cfg(test)] // calls `landed_member`
    /// A member told to land, its notice an hour old and its seat `cpd-1`.
    pub fn told_an_hour_ago(tag: &str) -> (util::Isolated, Store) {
        let (env, store) = scratch(tag);
        landed_member(&env, &store, true);
        claim(&store, "m-1", "cpd-1");
        tick(&store, &Fake::empty(), &mut Pass::new());
        let _ = (governed(), member_told(), stamped());
        let mut t = store.find_task("m-1").unwrap();
        let log = t.section("Log").unwrap_or_default();
        let aged: Vec<String> = log
            .lines()
            .map(|l| if l.contains(WHY_NOT) { format!("- {}{}", util::iso_at(util::epoch_secs() - 3600), &l[22..]) } else { l.to_string() })
            .collect();
        crate::model::set_section_in(&mut t.body, "Log", &format!("## Log\n\n{}\n", aged.join("\n")));
        store.save_task(&t).unwrap();
        LANDED_FOR.with(|l| l.borrow_mut().clear());
        LAND_FAILS.with(|f| *f.borrow_mut() = None);
        (env, store)
    }

    pub fn landed_for() -> Vec<String> {
        LANDED_FOR.with(|l| l.borrow_mut().drain(..).collect())
    }

    /// `wsp-350`, EdJ/wsp#6: in a project marked `lands: by-merge`, a verified
    /// row at review with commits off the trunk and an idle seat an hour after
    /// its notice is **not** landed by the run, and the notice says it waits
    /// for its PR to merge and orders no land. The same row with the field off
    /// is the test above: landed.
    #[test]
    fn a_verified_row_that_lands_by_merge_with_an_idle_seat_is_not_landed_and_the_notice_waits_for_the_pr() {
        let (env, store) = scratch("bymerge");
        landed_member(&env, &store, true);
        let mut p = store.project("p").unwrap();
        p.lands = crate::lands::BY_MERGE.into();
        store.save_project(&p).unwrap();
        let mut t = store.find_task("m-1").unwrap();
        crate::verification::write(&mut t, &[crate::verification::Pass::opened(None, None)]);
        store.save_task(&t).unwrap();
        crate::verification::record(&store, "m-1", crate::verification::State::Holds, "holds", None, None).unwrap();
        assert!(crate::cycle::verified(&store.tasks(), "m-1"), "the row is verified");
        claim(&store, "m-1", "cpd-1");
        let _ = (governed(), member_told(), stamped(), landed_for());

        tick(&store, &Fake::new(&[("cpd-1", Some(State::Idle))]), &mut Pass::new());
        let notice = store.find_task("m-1").unwrap().section("Log").unwrap_or_default();
        let notice = notice.lines().filter(|l| l.contains(WHY_NOT)).last().expect("the notice is on the row").to_string();
        assert!(
            notice.ends_with("wsp: this member is waiting because m-1 is at review, waiting for the PR to merge: it lands by merge (the project p), so wsp does not land it."),
            "the notice, golden: {notice}"
        );
        // This fake names no pid, so the verified seat's ending says it is left
        // (`wsp-799`): its own line, not the landing notice read here.
        let gov: Vec<String> = governed().into_iter().filter(|l| !l.contains("nothing names its process")).collect();
        assert_eq!(gov.len(), 1, "the seat is told once: {gov:?}");
        assert!(gov[0].contains("waiting for the PR to merge") && !gov[0].contains("`wsp land"), "no land is recommended: {}", gov[0]);
        let told = member_told();
        assert!(told.iter().any(|(id, t)| id == "m-1" && t.contains("waiting for the PR to merge") && t.contains("never `wsp land` it")), "{told:?}");

        // An hour on, the seat still idle: the run lands nothing.
        let mut t = store.find_task("m-1").unwrap();
        let log = t.section("Log").unwrap_or_default();
        let aged: Vec<String> = log
            .lines()
            .map(|l| if l.contains(WHY_NOT) { format!("- {}{}", util::iso_at(util::epoch_secs() - 3600), &l[22..]) } else { l.to_string() })
            .collect();
        crate::model::set_section_in(&mut t.body, "Log", &format!("## Log\n\n{}\n", aged.join("\n")));
        store.save_task(&t).unwrap();
        for _ in 0..3 {
            tick(&store, &Fake::new(&[("cpd-1", Some(State::Idle))]), &mut Pass::new());
        }
        assert!(landed_for().is_empty(), "a by-merge row is the reviewer's to land, idle seat or not");
        assert!(governed().is_empty(), "and the notice is not said again");
    }

    /// `wsp-1022`: the same row with no hold in is told what a by-merge member
    /// owes, the governor and the member alike, and neither is told that a
    /// verifier lands it.
    #[test]
    fn a_by_merge_row_with_no_hold_is_told_its_prs_merge_lands_it() {
        let (env, store) = scratch("bymergeunheld");
        landed_member(&env, &store, true);
        let mut p = store.project("p").unwrap();
        p.lands = crate::lands::BY_MERGE.into();
        store.save_project(&p).unwrap();
        assert!(!crate::cycle::verified(&store.tasks(), "m-1"), "no hold is in");
        claim(&store, "m-1", "cpd-1");
        let _ = (governed(), member_told(), stamped());

        tick(&store, &Fake::new(&[("cpd-1", Some(State::Idle))]), &mut Pass::new());
        let gov = governed();
        assert_eq!(
            gov,
            vec!["m-1 in the run run is at review, waiting for the PR to merge — it lands by merge (the project p), so neither \
                  wsp nor its seat lands it: the reviewer merges its PR, and the row lands when its commits reach the remote's \
                  trunk. It lands when its PR is merged: its member pushes its branch, opens the PR and ends with \
                  `wsp submit m-1`."
                .to_string()],
            "the governor's, golden"
        );
        let told = member_told();
        assert_eq!(
            told,
            vec![(
                "m-1".to_string(),
                "wsp: m-1 is at review, waiting for the PR to merge — it lands by merge (the project p), so never `wsp land` \
                 it or land by hand. Push your branch and open its PR if there is none; the row lands when the PR merges. It \
                 lands when its PR is merged: its member pushes its branch, opens the PR and ends with `wsp submit m-1`."
                    .to_string()
            )],
            "the member's, golden"
        );
        for said in [&gov[0], &told[0].1] {
            assert!(!said.contains("verifier"), "{said}");
        }
    }

    /// `wsp-328`, seen on `compounding-040`: the member moved itself to review
    /// without landing, and its seat sat idle holding the claim until the
    /// primary seat ran `wsp land` for it.
    #[test]
    fn a_member_unlanded_after_its_notice_with_an_idle_seat_is_landed_by_the_run_once() {
        let (_env, store) = told_an_hour_ago("landidle");
        tick(&store, &Fake::new(&[("cpd-1", Some(State::Idle))]), &mut Pass::new());
        assert_eq!(landed_for(), vec!["m-1".to_string()]);
        let gov = governed();
        assert!(gov.iter().any(|t| t.contains("wsp ran `wsp land m-1` for it") && t.contains("sat idle")), "{gov:?}");
        assert!(member_told().iter().any(|(id, t)| id == "m-1" && t.contains("is landed")));
        assert!(crate::message::raised(&store).is_empty(), "a clean land flags nobody");

        tick(&store, &Fake::new(&[("cpd-1", Some(State::Idle))]), &mut Pass::new());
        assert!(landed_for().is_empty(), "once per notice, not once a minute");
    }

    /// `wsp-341`: a ready row is waiting on its verifier, whose hold lands it.
    /// Landing it for an idle seat would merge work nobody has read.
    #[test]
    fn the_idle_seat_repair_does_not_land_a_ready_row() {
        let (env, store) = told_an_hour_ago("landready");
        let repo = env.path("repo");
        let tip = git_in(&repo, &["rev-parse", "m-1"]);
        let mut t = store.find_task("m-1").unwrap();
        crate::log::note(&store, &mut t, &format!("{READY} {} on m-1", tip.trim())).unwrap();
        assert_eq!(ready(&t).as_deref(), Some(tip.trim()));
        assert!(landed(&t).is_none(), "ready is not landed");
        assert_eq!(commit_of(&t).as_deref(), Some(tip.trim()));

        tick(&store, &Fake::new(&[("cpd-1", Some(State::Idle))]), &mut Pass::new());
        assert!(landed_for().is_empty(), "the run did not land work a verifier has not read");
        assert!(crate::message::raised(&store).is_empty());
    }

    /// compounding-050, 2026-11-02: a check sent the row back, the verifier's
    /// hold landed it, and it stood at doing with nothing working on it.
    #[test]
    fn a_landed_row_left_at_doing_with_no_seat_is_moved_to_review_once() {
        let (_env, store) = scratch("landeddoing");
        member(&store, "m-1", Status::Doing);
        let mut t = store.find_task("m-1").unwrap();
        t.log("sent back: wsp check failed at abc1234: tests");
        crate::log::note(&store, &mut t, &format!("{LANDED} 94f8684aaaaa on master")).unwrap();
        list(&store, &["m-1"], "claude");

        tick(&store, &Fake::empty(), &mut Pass::new());
        let t = store.find_task("m-1").unwrap();
        assert_eq!(t.status(), Status::Review);
        assert!(row_log(&store, "m-1").contains("nobody holds the row at doing"));
        assert!(governed().iter().any(|g| g.contains("m-1") && g.contains("moved it to review")), "{:?}", governed());
        let after = row_log(&store, "m-1");
        tick(&store, &Fake::empty(), &mut Pass::new());
        assert_eq!(row_log(&store, "m-1").matches("nobody holds the row").count(), after.matches("nobody holds the row").count());
    }

    #[test]
    fn a_landed_row_held_by_a_seat_is_left_at_doing() {
        let (_env, store) = in_flight("landedheld");
        let mut t = store.find_task("m-1").unwrap();
        crate::log::note(&store, &mut t, &format!("{LANDED} 94f8684aaaaa on master")).unwrap();
        tick(&store, &Fake::new(&[("cpd-1", Some(State::Idle))]), &mut Pass::new());
        assert_eq!(store.find_task("m-1").unwrap().status(), Status::Doing, "a claimed row has a seat");
    }

    #[test]
    fn a_landing_older_than_the_last_send_back_leaves_the_row_at_doing() {
        let (_env, store) = scratch("landedback");
        member(&store, "m-1", Status::Doing);
        let mut t = store.find_task("m-1").unwrap();
        t.log(&format!("{LANDED} 94f8684aaaaa on master"));
        crate::log::note(&store, &mut t, "sent back: the verifier blocked: not held").unwrap();
        list(&store, &["m-1"], "claude");
        tick(&store, &Fake::empty(), &mut Pass::new());
        assert_eq!(store.find_task("m-1").unwrap().status(), Status::Doing, "the landing is older than the send-back");
    }

    #[test]
    fn a_send_back_that_did_not_reach_its_pane_is_typed_when_the_seat_reads_idle_and_once() {
        let (_env, store) = in_flight("pendingtell");
        let mut t = store.find_task("m-1").unwrap();
        crate::log::note(&store, &mut t, "sent back: wsp check failed at abc1234: tests exit 7").unwrap();
        note_tell_pending(&store, "m-1");
        let _ = member_told();

        tick(&store, &Fake::new(&[("cpd-1", Some(State::Working))]), &mut Pass::new());
        assert!(member_told().iter().all(|(_, t)| !t.contains("sent m-1 back")), "a working seat is not typed over");

        tick(&store, &Fake::new(&[("cpd-1", Some(State::Idle))]), &mut Pass::new());
        let told = member_told();
        assert!(told.iter().any(|(id, t)| id == "m-1" && t.contains("sent m-1 back") && t.contains("tests exit 7")), "{told:?}");

        tick(&store, &Fake::new(&[("cpd-1", Some(State::Idle))]), &mut Pass::new());
        assert!(member_told().iter().all(|(_, t)| !t.contains("sent m-1 back")), "delivered once, not every tick");
    }

    /// `wsp-1041`: a row sent back twice while no seat held it. The seat that
    /// then starts is told both, the earlier one first.
    #[test]
    fn the_first_order_carries_every_send_back_no_seat_was_typed() {
        let (_env, store) = scratch("firstorderowed");
        member(&store, "m-1", Status::Review);
        for reason in ["the first thing owed", "the second thing owed"] {
            let args = crate::base::args::Args::synth("reopen", &["m-1", reason], &[("no-seat", "true")]);
            assert_eq!(crate::cmd_task::reopen(&store, &args), 0);
        }
        let said = crate::cycle::sent_back_order(&store.find_task("m-1").unwrap()).unwrap();
        let first = said.find("the first thing owed").unwrap_or_else(|| panic!("{said}"));
        assert!(first < said.find("the second thing owed").unwrap(), "{said}");

        // The seat takes that order, and its first idle tick types nothing.
        crate::cycle::sent_back_order_taken(&store, "m-1", &said);
        store.set_binding("cpd-1", serde_json::json!({ "task_id": "m-1" }));
        let _ = member_told();
        retry_undelivered_tells(&store, &Fake::new(&[("cpd-1", Some(State::Idle))]));
        assert!(member_told().is_empty());
        assert!(undelivered_reason(&store.find_task("m-1").unwrap()).is_none());
    }

    /// `wsp-1043`: between a new seat's claim and the record of its first
    /// order, the idle retry types it nothing, and the order carries each once.
    #[test]
    fn an_idle_retry_leaves_a_seat_alone_until_its_first_order_is_recorded() {
        let (_env, store) = scratch("startingseat");
        member(&store, "m-1", Status::Review);
        let args = crate::base::args::Args::synth("reopen", &["m-1", "the thing owed"], &[("no-seat", "true")]);
        assert_eq!(crate::cmd_task::reopen(&store, &args), 0);
        let _ = member_told();
        let idle = Fake::new(&[("cpd-1", Some(State::Idle))]);

        // The spawn: held from before the claim, the order composed after it.
        let starting = hold_for_first_order(&store, "m-1").expect("held");
        claim(&store, "m-1", "cpd-1");
        retry_undelivered_tells(&store, &idle);
        assert!(member_told().is_empty());
        let said = crate::cycle::sent_back_order(&store.find_task("m-1").unwrap()).unwrap();
        assert_eq!(said.matches("the thing owed").count(), 1, "{said}");

        crate::cycle::sent_back_order_taken(&store, "m-1", &said);
        drop(starting);
        retry_undelivered_tells(&store, &idle);
        assert!(member_told().is_empty());

        // A spawn that ends with its order not taken: the retry types it.
        let starting = hold_for_first_order(&store, "m-1").expect("held");
        note_tell_pending(&store, "m-1");
        retry_undelivered_tells(&store, &idle);
        assert!(member_told().is_empty());
        drop(starting);
        retry_undelivered_tells(&store, &idle);
        assert_eq!(member_told().len(), 1);
    }

    /// `wsp-1044`: a reason written while a reseated seat's first order is not
    /// yet recorded is not typed to its pane. The order composed after it carries
    /// it once; one composed before it leaves it to the idle retry.
    #[test]
    fn a_send_back_written_while_a_seat_is_starting_is_left_to_its_first_order() {
        let (_env, store) = scratch("startingreopen");
        member(&store, "m-1", Status::Review);
        let reopen = |reason: &str| {
            let args = crate::base::args::Args::synth("reopen", &["m-1", reason], &[("no-seat", "true")]);
            assert_eq!(crate::cmd_task::reopen(&store, &args), 0);
        };
        let order = || crate::cycle::sent_back_order(&store.find_task("m-1").unwrap()).unwrap();
        let idle = Fake::new(&[("cpd-1", Some(State::Idle))]);
        reopen("the first thing owed");
        let _ = member_told();

        let starting = hold_for_first_order(&store, "m-1").expect("held");
        claim(&store, "m-1", "cpd-1");
        reopen("the second thing owed");
        assert!(member_told().is_empty());
        let said = order();
        assert_eq!(said.matches("the first thing owed").count(), 1, "{said}");
        assert_eq!(said.matches("the second thing owed").count(), 1, "{said}");
        crate::cycle::sent_back_order_taken(&store, "m-1", &said);
        drop(starting);
        retry_undelivered_tells(&store, &idle);
        assert!(member_told().is_empty());

        // Written after the order was composed: typed once the spawn is over.
        let starting = hold_for_first_order(&store, "m-1").expect("held");
        let said = order();
        reopen("the third thing owed");
        assert!(member_told().is_empty());
        crate::cycle::sent_back_order_taken(&store, "m-1", &said);
        drop(starting);
        retry_undelivered_tells(&store, &idle);
        let told = member_told();
        assert_eq!(told.len(), 1, "{told:?}");
        assert_eq!(told[0].1.matches("the third thing owed").count(), 1, "{told:?}");
    }

    /// `wsp-1048`: a send-back written after a starting seat's order is composed
    /// leaves what that order carried delivered, and only it is typed.
    #[test]
    fn an_order_older_than_the_newest_send_back_delivers_what_it_carried() {
        let (_env, store) = scratch("staleorder");
        member(&store, "m-1", Status::Review);
        let reopen = |reason: &str| {
            let args = crate::base::args::Args::synth("reopen", &["m-1", reason], &[("no-seat", "true")]);
            assert_eq!(crate::cmd_task::reopen(&store, &args), 0);
        };
        reopen("the first thing owed");
        let _ = member_told();
        let starting = hold_for_first_order(&store, "m-1").expect("held");
        claim(&store, "m-1", "cpd-1");
        let said = crate::cycle::sent_back_order(&store.find_task("m-1").unwrap()).unwrap();
        reopen("the second thing owed");
        crate::cycle::sent_back_order_taken(&store, "m-1", &said);
        drop(starting);
        let owed = undelivered_reason(&store.find_task("m-1").unwrap()).expect("still owed");
        assert!(owed.contains("the second thing owed") && !owed.contains("the first thing owed"), "{owed}");

        let idle = Fake::new(&[("cpd-1", Some(State::Idle))]);
        retry_undelivered_tells(&store, &idle);
        let told = member_told();
        assert_eq!(told.len(), 1, "{told:?}");
        assert!(told[0].1.contains("the second thing owed") && !told[0].1.contains("the first thing owed"), "{told:?}");
        assert_eq!(undelivered_reason(&store.find_task("m-1").unwrap()), None, "both delivered");
    }

    /// `wsp-1048`: the same where the later send-back is a verdict, whose head
    /// the order composed before it does not have.
    #[test]
    fn a_verdict_written_after_an_order_is_composed_leaves_only_itself_owed() {
        let (_env, store) = scratch("staleverdict");
        member(&store, "m-1", Status::Doing);
        let blocked = |text: &str| {
            let mut t = store.find_task("m-1").unwrap();
            crate::verification::send_back(&mut t, util::now_iso(), "the verifier blocked", None, text, None);
            store.save_task(&t).unwrap();
            note_tell_pending(&store, "m-1");
        };
        blocked("the first thing owed");
        let said = crate::cycle::sent_back_order(&store.find_task("m-1").unwrap()).unwrap();
        blocked("the second thing owed");
        crate::cycle::sent_back_order_taken(&store, "m-1", &said);
        let owed = undelivered_reason(&store.find_task("m-1").unwrap()).expect("still owed");
        assert!(owed.contains("the second thing owed") && !owed.contains("the first thing owed"), "{owed}");
    }

    /// `wsp-1048`: the leg's order has the same reach.
    #[test]
    fn a_legs_order_older_than_the_newest_send_back_delivers_what_it_carried() {
        let (_env, store) = legs_row("staleleg");
        blocked_with(&store, "the first thing owed");
        blocked_with(&store, "the second thing owed");
        let said = crate::cycle::leg_sent_back_order(&store.find_task("m-1").unwrap(), "rework").expect("owed");
        blocked_with(&store, "the third thing owed");
        crate::cycle::leg_sent_back_order_taken(&store, "m-1", "rework", &said);
        let owed = undelivered_reason(&store.find_task("m-1").unwrap()).expect("still owed");
        assert!(owed.contains("the third thing owed") && !owed.contains("the second thing owed"), "{owed}");
    }

    /// `wsp-1041`: a newer send-back that goes to no pane, here to a rework leg,
    /// is owed after the older one the pane refused, not overtaken by it.
    #[test]
    fn a_send_back_a_rework_leg_carries_is_typed_after_the_older_one_still_owed() {
        let (_env, store) = scratch("reworkowed");
        member(&store, "m-1", Status::Doing);
        let send_back = |text: &str| {
            let mut t = store.find_task("m-1").unwrap();
            crate::verification::send_back(&mut t, util::now_iso(), "the verifier blocked", None, text, None);
            store.save_task(&t).unwrap();
            crate::verification::deliver_unless_reworked(&store, "m-1", text);
        };
        store.set_binding("cpd-1", serde_json::json!({ "task_id": "m-1" }));
        crate::cycle::tests::TELL_REFUSED.with(|r| r.set(true));
        send_back("the first thing owed");
        crate::cycle::tests::TELL_REFUSED.with(|r| r.set(false));
        let mut t = store.find_task("m-1").unwrap();
        let old = [crate::legs::Leg { state: crate::legs::State::Done, ..crate::legs::Leg::pending("build", "x") }];
        crate::legs::write(&mut t, &old);
        store.save_task(&t).unwrap();
        let _ = member_told();
        send_back("the second thing owed");
        assert!(crate::legs::rework_open(&crate::legs::legs(&store.find_task("m-1").unwrap())));
        assert!(member_told().is_empty(), "the leg carries it");

        retry_undelivered_tells(&store, &Fake::new(&[("cpd-1", Some(State::Idle))]));
        let told = member_told();
        assert_eq!(told.len(), 1, "{told:?}");
        assert!(told[0].1.find("the first thing owed").unwrap() < told[0].1.find("the second thing owed").unwrap(), "{told:?}");
        retry_undelivered_tells(&store, &Fake::new(&[("cpd-1", Some(State::Idle))]));
        assert!(member_told().is_empty(), "once");
    }

    /// `m-1` as legs with its one leg done, and the send-back as a verdict
    /// makes it: the move, then the delivery.
    fn legs_row(tag: &str) -> (util::Isolated, Store) {
        let (env, store) = scratch(tag);
        member(&store, "m-1", Status::Doing);
        let mut t = store.find_task("m-1").unwrap();
        let old = [crate::legs::Leg { state: crate::legs::State::Done, ..crate::legs::Leg::pending("build", "x") }];
        crate::legs::write(&mut t, &old);
        store.save_task(&t).unwrap();
        (env, store)
    }

    fn blocked_with(store: &Store, text: &str) {
        let mut t = store.find_task("m-1").unwrap();
        crate::verification::send_back(&mut t, util::now_iso(), "the verifier blocked", None, text, None);
        store.save_task(&t).unwrap();
        crate::verification::deliver_unless_reworked(store, "m-1", text);
    }

    /// `wsp-1042`: a second verdict while the first one's rework leg is open is
    /// in no leg's order, so it is typed to the leg's seat, after what that seat
    /// refused, and once.
    #[test]
    fn a_second_verdict_while_a_rework_leg_is_open_is_typed_to_its_seat_once() {
        let (_env, store) = legs_row("secondverdict");
        let _ = member_told();
        blocked_with(&store, "the first thing owed");
        assert!(crate::legs::rework_open(&crate::legs::legs(&store.find_task("m-1").unwrap())));
        assert!(member_told().is_empty(), "the leg carries it");
        store.set_binding("cpd-1", serde_json::json!({ "task_id": "m-1" }));
        let idle = Fake::new(&[("cpd-1", Some(State::Idle))]);

        blocked_with(&store, "the second thing owed");
        let told = member_told();
        assert_eq!(told.len(), 1, "{told:?}");
        assert!(told[0].1.contains("the second thing owed") && !told[0].1.contains("the first thing owed"), "{told:?}");
        retry_undelivered_tells(&store, &idle);
        assert!(member_told().is_empty(), "and the idle retry types nothing");

        crate::cycle::tests::TELL_REFUSED.with(|r| r.set(true));
        blocked_with(&store, "the third thing owed");
        crate::cycle::tests::TELL_REFUSED.with(|r| r.set(false));
        blocked_with(&store, "the fourth thing owed");
        let told = member_told();
        assert_eq!(told.len(), 1, "{told:?}");
        assert!(told[0].1.find("the third thing owed").unwrap() < told[0].1.find("the fourth thing owed").unwrap(), "{told:?}");
        retry_undelivered_tells(&store, &idle);
        assert!(member_told().is_empty());
    }

    /// `wsp-1042`: with no seat on the open rework leg, the second verdict is
    /// owed to the order the leg's seat starts with, which does not repeat the
    /// first; once that is taken the idle retry types nothing.
    #[test]
    fn a_second_verdict_with_no_seat_is_carried_by_the_rework_legs_order() {
        let (_env, store) = legs_row("secondnoseat");
        blocked_with(&store, "the first thing owed");
        let order = || crate::cycle::leg_sent_back_order(&store.find_task("m-1").unwrap(), "rework");
        assert_eq!(order(), None, "the leg's own order has the first verdict");
        blocked_with(&store, "the second thing owed");
        let said = order().expect("owed to the next order");
        assert!(said.contains("the second thing owed") && !said.contains("the first thing owed"), "{said}");

        crate::cycle::leg_sent_back_order_taken(&store, "m-1", "rework", &said);
        store.set_binding("cpd-1", serde_json::json!({ "task_id": "m-1" }));
        let _ = member_told();
        retry_undelivered_tells(&store, &Fake::new(&[("cpd-1", Some(State::Idle))]));
        assert!(member_told().is_empty());
        assert_eq!(order(), None, "once");
    }

    /// `wsp-1049`: a send-back written while the idle retry types the older
    /// ones is not in what it typed, so the retry's mark stops short of it.
    /// So too one written before the retry read the row and marked undelivered
    /// only after.
    #[test]
    fn a_send_back_written_while_the_idle_retry_types_the_older_one_stays_owed() {
        /// Idle, and the second send-back's delivery fails at the look the
        /// retry takes between reading what is owed and typing it.
        struct FailsMidRetry<'a> {
            store: &'a Store,
            written: bool,
        }
        fn second(store: &Store) {
            let mut t = store.find_task("m-1").unwrap();
            crate::log::note(store, &mut t, "sent back: the second thing owed").unwrap();
        }
        impl Seats for FailsMidRetry<'_> {
            fn state(&self, _seat: &str) -> Option<State> {
                Some(State::Idle)
            }
            fn shells(&self, _seats: &[&str]) -> crate::waiting::Shells {
                if !self.written {
                    second(self.store);
                }
                note_tell_pending(self.store, "m-1");
                Default::default()
            }
        }
        for written in [false, true] {
            let (_env, store) = in_flight(if written { "midretrywritten" } else { "midretry" });
            let mut t = store.find_task("m-1").unwrap();
            crate::log::note(&store, &mut t, "sent back: the first thing owed").unwrap();
            note_tell_pending(&store, "m-1");
            if written {
                second(&store);
            }
            let _ = member_told();

            retry_undelivered_tells(&store, &FailsMidRetry { store: &store, written });
            let told = member_told();
            assert_eq!(told.len(), 1, "{told:?}");
            assert!(told[0].1.contains("the first thing owed") && !told[0].1.contains("second thing"), "{told:?}");
            let owed = undelivered_reason(&store.find_task("m-1").unwrap());
            assert_eq!(owed.as_deref(), Some("the second thing owed"), "written before the read: {written}");
        }
    }

    /// `wsp-1053`: a seat gone between the retry's read and its tell was typed
    /// nothing, so the send-back stays owed and the next seat gets it.
    #[test]
    fn a_seat_gone_between_the_idle_retrys_read_and_its_tell_is_still_owed_the_send_back() {
        /// Idle, and gone at the look the retry takes before it types.
        struct Leaves<'a>(&'a Store);
        impl Seats for Leaves<'_> {
            fn state(&self, _seat: &str) -> Option<State> {
                Some(State::Idle)
            }
            fn shells(&self, _seats: &[&str]) -> crate::waiting::Shells {
                self.0.clear_binding("cpd-1");
                Default::default()
            }
        }
        let (_env, store) = in_flight("gonemidretry");
        let mut t = store.find_task("m-1").unwrap();
        crate::log::note(&store, &mut t, "sent back: the thing owed").unwrap();
        note_tell_pending(&store, "m-1");
        let _ = (member_told(), ended());

        retry_undelivered_tells(&store, &Leaves(&store));
        assert!(member_told().is_empty());
        assert!(ended().is_empty());
        let owed = undelivered_reason(&store.find_task("m-1").unwrap());
        assert_eq!(owed.as_deref(), Some("the thing owed"));

        store.set_binding("cpd-2", serde_json::json!({ "task_id": "m-1" }));
        retry_undelivered_tells(&store, &Fake::new(&[("cpd-2", Some(State::Idle))]));
        let told = member_told();
        assert!(told.len() == 1 && told[0].1.contains("the thing owed"), "{told:?}");
    }

    /// `wsp-1056`: a send-back `wsp tell` only holds in a seat's spool is not
    /// delivered, so it is still owed when that seat ends, and the next one is
    /// typed it.
    #[test]
    fn a_send_back_held_in_a_seats_spool_is_owed_when_the_seat_ends() {
        use crate::cycle::tests::TELL_HELD;
        let (_env, store) = in_flight("heldthengone");
        let mut t = store.find_task("m-1").unwrap();
        crate::log::note(&store, &mut t, "sent back: the first thing").unwrap();
        note_tell_pending(&store, "m-1");
        crate::log::note(&store, &mut store.find_task("m-1").unwrap(), "sent back: the second thing").unwrap();
        let _ = (member_told(), ended());
        let owed = || undelivered_reason(&store.find_task("m-1").unwrap());

        TELL_HELD.with(|r| r.set(true));
        crate::cmd_task::deliver_reason(&store, "m-1", "the second thing");
        TELL_HELD.with(|r| r.set(false));
        assert_eq!(owed().as_deref(), Some("the first thing; then: the second thing"));

        store.clear_binding("cpd-1");
        store.set_binding("cpd-2", serde_json::json!({ "task_id": "m-1" }));
        retry_undelivered_tells(&store, &Fake::new(&[("cpd-2", Some(State::Idle))]));
        let told = member_told();
        assert!(told.len() == 1 && told[0].1.contains("the first thing; then: the second thing"), "{told:?}");
        assert!(ended().is_empty());
        assert_eq!(owed(), None);
    }

    /// `wsp-1056`: a send-back wsp writes itself has a `## Log` line worded
    /// otherwise than the sentence typed (a verdict, a block answered by a
    /// decision). Held, then typed from the spool, nothing is owed, and the
    /// idle retry types nothing.
    #[test]
    fn a_held_verdict_or_answer_once_typed_is_not_typed_again() {
        use crate::cycle::tests::TELL_HELD;
        let (_env, store) = in_flight("heldverdict");
        let owed = || undelivered_reason(&store.find_task("m-1").unwrap());
        let idle = Fake::new(&[("cpd-1", Some(State::Idle))]);
        let typed_from_the_spool = || {
            let held = held_send_backs(&store, "cpd-1");
            assert_eq!(held.len(), 1, "{held:?}");
            assert!(owed().is_some());
            let _ = (member_told(), ended());
            held_send_back_typed(&store, "cpd-1", &held[0].said);
            assert_eq!(owed(), None);
            retry_undelivered_tells(&store, &idle);
            assert!(member_told().is_empty() && ended().is_empty());
        };

        let verdict = "Checked at abc1234: the diff.\n\nWhat does not hold: it is typed twice.";
        let mut t = store.find_task("m-1").unwrap();
        crate::verification::send_back(&mut t, util::now_iso(), "the verifier blocked", Some("abc1234"), verdict, None);
        store.save_task(&t).unwrap();
        TELL_HELD.with(|r| r.set(true));
        crate::verification::deliver_unless_reworked(&store, "m-1", verdict);
        TELL_HELD.with(|r| r.set(false));
        typed_from_the_spool();

        let mut t = store.find_task("m-1").unwrap();
        crate::log::note(&store, &mut t, "sent back: answered by d2 to its block (which one?): the second").unwrap();
        TELL_HELD.with(|r| r.set(true));
        crate::cmd_task::deliver_reason(&store, "m-1", "answered by d2: the second (`wsp show m-1` has it whole)");
        TELL_HELD.with(|r| r.set(false));
        typed_from_the_spool();
    }

    /// `wsp-1063`: a second send-back written while the first is still held in
    /// the seat's spool does not carry the first: the spool types that whole,
    /// and the second as itself, so the first is not typed again as its
    /// `## Log` line ahead of the second. Typed in order, nothing is owed and
    /// the idle retry types nothing; a seat that ends with both leaves both
    /// owed, and the next seat is typed both, once.
    #[test]
    fn a_second_send_back_held_behind_the_first_does_not_repeat_it() {
        use crate::cycle::tests::TELL_HELD;
        let (_env, store) = in_flight("twoheld");
        let owed = || undelivered_reason(&store.find_task("m-1").unwrap());
        let block = |verdict: &str| {
            let mut t = store.find_task("m-1").unwrap();
            crate::verification::send_back(&mut t, util::now_iso(), "the verifier blocked", Some("abc1234"), verdict, None);
            store.save_task(&t).unwrap();
            TELL_HELD.with(|r| r.set(true));
            crate::verification::deliver_unless_reworked(&store, "m-1", verdict);
            TELL_HELD.with(|r| r.set(false));
        };
        let first = "Checked at abc1234: the diff.\n\nWhat does not hold: the first thing.";
        let second = "Checked at abc1234: the diff again.\n\nWhat does not hold: the second thing.";
        block(first);
        block(second);

        let held = held_send_backs(&store, "cpd-1");
        let said: Vec<&str> = held.iter().map(|h| h.said.as_str()).collect();
        assert_eq!(said, [format!("wsp sent m-1 back: {first}"), format!("wsp sent m-1 back: {second}")], "{held:?}");
        assert_eq!(held.iter().map(|h| h.through).collect::<Vec<_>>(), [1, 2]);

        let _ = (member_told(), ended());
        held_send_back_typed(&store, "cpd-1", &held[0].said);
        let left = owed().unwrap_or_default();
        assert!(left.contains("the second thing") && !left.contains("the first thing"), "{left}");
        held_send_back_typed(&store, "cpd-1", &held[1].said);
        assert_eq!(owed(), None);
        retry_undelivered_tells(&store, &Fake::new(&[("cpd-1", Some(State::Idle))]));
        assert!(member_told().is_empty() && ended().is_empty());

        // Both held again, and the seat ends: both stay owed, and the next seat
        // is typed each once, in order.
        block(first);
        block(second);
        assert_eq!(forget_held_send_backs(&store, "cpd-1").len(), 2);
        let left = owed().unwrap_or_default();
        assert_eq!(left.matches("the verifier blocked").count(), 2, "{left}");
        assert!(left.find("the first thing") < left.find("the second thing"), "{left}");
        store.clear_binding("cpd-1");
        store.set_binding("cpd-2", serde_json::json!({ "task_id": "m-1" }));
        retry_undelivered_tells(&store, &Fake::new(&[("cpd-2", Some(State::Idle))]));
        let told = member_told();
        assert!(told.len() == 1 && told[0].1 == format!("wsp sent m-1 back: {left}"), "{told:?}");
        assert_eq!(owed(), None);
    }

    /// `wsp-1056`: the idle retry that finds the send-back still in the seat's
    /// spool types that, a verdict whole, not the log's line about it, once.
    #[test]
    fn the_idle_retry_types_a_held_send_back_as_the_spool_has_it() {
        use crate::cycle::tests::TELL_HELD;
        let (_env, store) = in_flight("retryheld");
        let verdict = "Checked at abc1234: the diff.\n\nWhat does not hold: the tail.";
        let mut t = store.find_task("m-1").unwrap();
        crate::verification::send_back(&mut t, util::now_iso(), "the verifier blocked", Some("abc1234"), verdict, None);
        store.save_task(&t).unwrap();
        TELL_HELD.with(|r| r.set(true));
        crate::verification::deliver_unless_reworked(&store, "m-1", verdict);
        TELL_HELD.with(|r| r.set(false));
        let _ = (member_told(), ended());
        let idle = Fake::new(&[("cpd-1", Some(State::Idle))]);

        retry_undelivered_tells(&store, &idle);
        retry_undelivered_tells(&store, &idle);
        let told = member_told();
        assert!(told.len() == 1 && told[0].1 == format!("wsp sent m-1 back: {verdict}"), "{told:?}");
        assert_eq!(undelivered_reason(&store.find_task("m-1").unwrap()), None);
        assert!(held_send_backs(&store, "cpd-1").is_empty() && ended().is_empty());
    }

    /// `wsp-1059`: the idle retry types past a send-back's order only where the
    /// order will not, or has sat queued [`TELL_RETRY_FOR`].
    #[test]
    fn the_idle_retry_leaves_a_queued_send_back_to_its_order() {
        use wsp_store_contract::OrderState as S;
        assert_eq!(past_order(Some(S::Queued), Some(1)), PastOrder::Wait);
        assert_eq!(past_order(Some(S::Queued), Some(TELL_RETRY_FOR)), PastOrder::Cancel);
        assert_eq!(past_order(Some(S::Typed), Some(TELL_RETRY_FOR)), PastOrder::Wait);
        assert_eq!(past_order(Some(S::Acknowledged), None), PastOrder::Wait);
        assert_eq!(past_order(Some(S::Failed), Some(1)), PastOrder::Type);
        assert_eq!(past_order(None, Some(1)), PastOrder::Type);
    }

    /// `wsp-1056`: the spool typing a held send-back is what delivers it, as far
    /// as the sentence carries: one sent since stays owed.
    #[test]
    fn a_held_send_back_once_typed_is_owed_no_longer_and_a_later_one_still_is() {
        let (_env, store) = in_flight("heldtyped");
        let back = |reason: &str| {
            let mut t = store.find_task("m-1").unwrap();
            crate::log::note(&store, &mut t, &format!("sent back: {reason}")).unwrap();
            note_tell_pending(&store, "m-1");
        };
        let owed = || undelivered_reason(&store.find_task("m-1").unwrap());
        back("the check is red");
        note_held_send_back(&store, "cpd-1", "m-1", "wsp sent m-1 back: the check is red", 1);
        back("red");
        held_send_back_typed(&store, "cpd-1", "wsp sent m-1 back: the check is red");
        assert_eq!(owed().as_deref(), Some("red"));
        // Typed before `deliver_reason` came to mark it: not marked after.
        crate::repair::note_tell_delivered(&store, "m-1", None);
        note_tell_held(&store, "m-1", 2);
        assert_eq!(owed(), None);
    }

    /// `wsp-658`, fixed in `wsp-659`: compounding-695 and -671 sat idle at an
    /// empty prompt for 5-10 minutes after a rebase send-back, the run reading
    /// them idle and `wsp tell` refusing them as unable to vouch for a prompt;
    /// `--anyway` by hand delivered. The run's retry is that look, so it says
    /// `--anyway`: typed on the first idle tick, and the seat is not ended.
    #[test]
    fn a_send_back_to_an_idle_seat_tell_cannot_vouch_for_is_typed_on_the_first_idle_tick() {
        let (_env, store) = in_flight("unvouchedtell");
        let mut t = store.find_task("m-1").unwrap();
        crate::log::note(&store, &mut t, "sent back: wsp's rebase at ae627c58 does not apply cleanly").unwrap();
        note_tell_pending(&store, "m-1");
        let _ = (member_told(), ended());
        crate::cycle::tests::TELL_UNVOUCHED.with(|r| r.set(true));
        tick(&store, &Fake::new(&[("cpd-1", Some(State::Idle))]), &mut Pass::new());
        crate::cycle::tests::TELL_UNVOUCHED.with(|r| r.set(false));
        let told = member_told();
        assert!(told.iter().any(|(id, t)| id == "m-1" && t.contains("does not apply cleanly")), "{told:?}");
        assert!(ended().is_empty(), "the seat took it, so it is not ended");
        assert!(undelivered_reason(&store.find_task("m-1").unwrap()).is_none(), "and nothing is owed");
    }

    #[test]
    fn a_send_back_an_idle_seat_still_refuses_ends_the_seat_so_the_run_starts_the_row_afresh() {
        let (_env, store) = in_flight("refusedtell");
        let mut t = store.find_task("m-1").unwrap();
        crate::log::note(&store, &mut t, "sent back: the verifier blocked: not held").unwrap();
        note_tell_pending(&store, "m-1");
        let _ = ended();
        crate::cycle::tests::TELL_REFUSED.with(|r| r.set(true));
        tick(&store, &Fake::new(&[("cpd-1", Some(State::Working))]), &mut Pass::new());
        assert!(ended().is_empty(), "a working seat is left alone");
        tick(&store, &Fake::new(&[("cpd-1", Some(State::Idle))]), &mut Pass::new());
        crate::cycle::tests::TELL_REFUSED.with(|r| r.set(false));
        assert_eq!(ended(), ["m-1"], "refused on an idle seat: ended in one tick");
        assert!(stamped().iter().any(|l| l.contains("m-1") && l.contains("ending it")));
    }

    /// `compounding-469`: the verdict path made the held answer's mistake — compound's
    /// "delivery still pending after 30s, asked again next tick under the same id" read as
    /// a refusal, and a second one ended the seat.
    #[test]
    fn a_send_back_still_pending_in_the_backend_is_asked_again_and_not_counted_as_refused() {
        let (_env, store) = in_flight("pendingbackend");
        let mut t = store.find_task("m-1").unwrap();
        crate::log::note(&store, &mut t, "sent back: the verifier blocked: not held").unwrap();
        note_tell_pending(&store, "m-1");
        let _ = (member_told(), ended(), stamped());

        // First idle tick, the backend still pending; and again, and again.
        crate::cycle::tests::TELL_PENDING_BACKEND.with(|r| r.set(true));
        for _ in 0..3 {
            tick(&store, &Fake::new(&[("cpd-1", Some(State::Idle))]), &mut Pass::new());
        }
        crate::cycle::tests::TELL_PENDING_BACKEND.with(|r| r.set(false));
        assert!(ended().is_empty(), "a pending delivery does not end the seat, however many ticks");
        assert!(member_told().iter().all(|(_, t)| !t.contains("sent m-1 back")), "nothing typed while pending");
        assert!(undelivered_reason(&store.find_task("m-1").unwrap()).is_some(), "still owed");
        assert!(stamped().iter().any(|l| l.contains("m-1") && l.contains("still pending")));

        // The backend finishes: typed at the next idle tick, once.
        tick(&store, &Fake::new(&[("cpd-1", Some(State::Idle))]), &mut Pass::new());
        let told = member_told();
        assert_eq!(told.iter().filter(|(id, t)| id == "m-1" && t.contains("sent m-1 back")).count(), 1, "{told:?}");
        assert!(undelivered_reason(&store.find_task("m-1").unwrap()).is_none());
        tick(&store, &Fake::new(&[("cpd-1", Some(State::Idle))]), &mut Pass::new());
        assert!(member_told().iter().all(|(_, t)| !t.contains("sent m-1 back")), "once");
        assert!(ended().is_empty());
    }

    /// A delivery pending for longer than the backend's own window is a failure that has
    /// lasted, and ends the seat as a refusal does.
    #[test]
    fn a_send_back_pending_past_the_retry_window_is_read_as_refused() {
        let (_env, store) = in_flight("pendingold");
        let mut t = store.find_task("m-1").unwrap();
        let old = crate::util::iso_at(crate::util::epoch_secs() - TELL_RETRY_FOR - 60);
        crate::model::set_section_in(&mut t.body, "Log", &format!("- {old} sent back: the verifier blocked: not held"));
        store.save_task(&t).unwrap();
        note_tell_pending(&store, "m-1");
        let _ = ended();
        crate::cycle::tests::TELL_PENDING_BACKEND.with(|r| r.set(true));
        tick(&store, &Fake::new(&[("cpd-1", Some(State::Idle))]), &mut Pass::new());
        crate::cycle::tests::TELL_PENDING_BACKEND.with(|r| r.set(false));
        assert_eq!(ended(), ["m-1"]);
    }

    /// What each state of a row's log answers, in one place.
    #[test]
    fn ready_and_commit_of_read_the_log_newest_first_and_landed_supersedes_ready() {
        let mut t = Task::new("m", "m-1");
        assert_eq!((ready(&t), commit_of(&t), landed(&t)), (None, None, None));
        t.log(&format!("{READY} aaaaaaa1111 on m-1"));
        assert_eq!(ready(&t).as_deref(), Some("aaaaaaa1111"));
        assert_eq!(commit_of(&t).as_deref(), Some("aaaaaaa1111"));
        assert_eq!(landed(&t), None);
        t.log(&format!("{READY} bbbbbbb2222 on m-1"));
        assert_eq!(ready(&t).as_deref(), Some("bbbbbbb2222"), "the newest ready line");
        t.log(&format!("{LANDED} bbbbbbb2222333 on master"));
        assert_eq!(ready(&t), None, "a landing of that commit ends the wait");
        assert_eq!(landed(&t).as_deref(), Some("bbbbbbb2222333"));
        assert_eq!(commit_of(&t).as_deref(), Some("bbbbbbb2222333"));
    }

    #[test]
    fn a_member_told_a_moment_ago_is_given_its_grace_whatever_its_seat_reads() {
        let (env, store) = scratch("landgrace");
        landed_member(&env, &store, true);
        claim(&store, "m-1", "cpd-1");
        tick(&store, &Fake::empty(), &mut Pass::new());
        tick(&store, &Fake::new(&[("cpd-1", Some(State::Idle))]), &mut Pass::new());
        assert!(landed_for().is_empty(), "inside the grace the agent has time to land");
    }

    #[test]
    fn a_seat_that_is_working_blocked_starting_or_unreadable_is_not_landed_over() {
        let (_env, store) = told_an_hour_ago("landworking");
        for state in [State::Working, State::Blocked, State::Starting] {
            tick(&store, &Fake::new(&[("cpd-1", Some(state))]), &mut Pass::new());
            assert!(landed_for().is_empty(), "{state:?}: somebody is there");
        }
        tick(&store, &Fake::empty(), &mut Pass::new());
        assert!(landed_for().is_empty(), "a seat nothing can read is left alone");
    }

    #[test]
    fn a_member_whose_seat_is_gone_is_landed() {
        let (_env, store) = told_an_hour_ago("landgone");
        tick(&store, &Absent(vec!["cpd-1".into()]), &mut Pass::new());
        assert_eq!(landed_for(), vec!["m-1".to_string()]);
    }

    #[test]
    fn a_member_with_no_seat_at_all_is_landed() {
        let (_env, store) = told_an_hour_ago("landnoseat");
        store.clear_binding("cpd-1");
        tick(&store, &Fake::empty(), &mut Pass::new());
        assert_eq!(landed_for(), vec!["m-1".to_string()]);
    }

    #[test]
    fn a_land_the_run_could_not_make_flags_the_person_and_is_not_tried_again() {
        let (_env, store) = told_an_hour_ago("landfails");
        LAND_FAILS.with(|f| *f.borrow_mut() = Some("the rebase onto master does not apply cleanly: conflict in a.txt".into()));
        tick(&store, &Fake::new(&[("cpd-1", Some(State::Idle))]), &mut Pass::new());
        assert_eq!(landed_for().len(), 1);
        let flags = crate::message::raised(&store);
        assert_eq!(flags.len(), 1, "{flags:?}");
        assert_eq!(flags[0].about, crate::message::About::Task("m-1".into()));
        assert!(flags[0].text.contains("conflict in a.txt") && flags[0].text.contains("could not land it"), "{}", flags[0].text);
        assert!(governed().iter().any(|t| t.contains("The person is flagged")));
        tick(&store, &Fake::new(&[("cpd-1", Some(State::Idle))]), &mut Pass::new());
        assert!(landed_for().is_empty() && crate::message::raised(&store).len() == 1, "told once, tried once");
    }

    /// The barrier's own silence, one level up: every member settled, the run
    /// does not move, and nothing said which member holds it. `cycle.log` names
    /// the ids, because a count is the question a reader has and cannot act on.
    #[test]
    fn a_barrier_that_cannot_open_names_the_members_it_is_waiting_on() {
        let (env, store) = scratch("barrierwait");
        landed_member(&env, &store, false);
        let mut v = Task::new("Verify m-1", "v-1");
        v.parent = Some("m-1".into());
        v.tags = vec![crate::cycle::VERIFY_TAG.into()];
        v.set_status(Status::Doing);
        store.save_task(&v).unwrap();

        tick(&store, &Fake::empty(), &mut Pass::new());
        assert!(
            stamped().iter().any(|l| l.contains("the barrier still waits on m-1")),
            "{:?}",
            stamped()
        );
    }

    /// A group of `m-1` and `m-2`, verified, and `m-3`, parked on `after`.
    fn held_by_a_parked_member(store: &Store, after: &[&str]) {
        for id in ["m-1", "m-2"] {
            member(store, id, Status::Review);
            crate::verification::record(store, id, crate::verification::State::Holds, "it holds", None, None).unwrap();
        }
        let mut t = Task::new("m-3", "m-3");
        t.set_status(Status::Parked);
        t.after = after.iter().map(|a| a.to_string()).collect();
        t.log("parked: comes back when p-1 has landed");
        store.save_task(&t).unwrap();
        list(store, &["m-1", "m-2", "m-3"], "claude");
    }

    fn said_of_the_parked() -> Vec<String> {
        stamped().into_iter().filter(|l| l.contains("waits on m-3: parked")).collect()
    }

    fn items(store: &Store) -> Vec<String> {
        crate::message::for_the_person(store).into_iter().filter(|m| m.about.task() == Some("m-3")).map(|m| m.text).collect()
    }

    /// `wsp-851`: the third member is parked on a prerequisite that has landed.
    /// One line and one item on the first tick, neither again until it changes.
    #[test]
    fn a_member_parked_on_a_landed_prerequisite_is_said_and_asked_once() {
        let (_env, store) = scratch("parkedlanded");
        member(&store, "p-1", Status::Doing);
        held_by_a_parked_member(&store, &["p-1"]);
        tick(&store, &Fake::empty(), &mut Pass::new());
        let said = said_of_the_parked();
        assert!(said.len() == 1 && said[0].contains("p-1 has not landed"), "{said:?}");

        let mut p = store.find_task("p-1").unwrap();
        p.log(&format!("{LANDED} c9a5c581639b54db01dbb88ff344c8892baca5e7 on master"));
        p.set_status(Status::Review);
        store.save_task(&p).unwrap();
        tick(&store, &Fake::empty(), &mut Pass::new());
        let said = said_of_the_parked();
        assert_eq!(said.len(), 1, "{said:?}");
        assert!(said[0].contains("its prerequisite p-1 has landed") && said[0].contains("comes back when"), "{}", said[0]);
        let asked = items(&store);
        assert!(asked.len() == 1 && asked[0].contains("p-1 has landed") && asked[0].contains("wsp unpark m-3"), "{asked:?}");

        tick(&store, &Fake::empty(), &mut Pass::new());
        assert!(said_of_the_parked().is_empty(), "not again until it changes");
        assert_eq!(items(&store), asked);
        assert_eq!(store.find_task("m-3").unwrap().status(), Status::Parked, "the person decides");
    }

    /// `wsp-851`: no prerequisite at all. One item naming the row and the verbs,
    /// closed once `wsp unpark` has moved it, and raised again on a new park.
    #[test]
    fn a_group_held_only_by_a_parked_member_asks_the_person_once_and_unpark_closes_it() {
        let (_env, store) = scratch("parkedalone");
        held_by_a_parked_member(&store, &[]);
        tick(&store, &Fake::empty(), &mut Pass::new());
        tick(&store, &Fake::empty(), &mut Pass::new());
        assert_eq!(said_of_the_parked().len(), 1);
        let asked = items(&store);
        assert!(
            asked.len() == 1 && asked[0].contains("it names no prerequisite") && asked[0].contains("wsp unpark m-3")
                && asked[0].contains("wsp worklist cut run m-3"),
            "{asked:?}"
        );

        let args = crate::base::args::Args::synth("unpark", &["m-3"], &[]);
        assert_eq!(crate::cmd_task::unpark(&store, &args), 0);
        assert_eq!(store.find_task("m-3").unwrap().status(), Status::Todo);
        assert_eq!(crate::cmd_task::unpark(&store, &args), 1, "only a parked row");
        tick(&store, &Fake::empty(), &mut Pass::new());
        assert!(items(&store).is_empty(), "{:?}", items(&store));

        let mut t = store.find_task("m-3").unwrap();
        t.set_status(Status::Parked);
        t.log("parked: comes back when p-1 has landed");
        store.save_task(&t).unwrap();
        tick(&store, &Fake::empty(), &mut Pass::new());
        assert_eq!(items(&store).len(), 1, "a new park is a new wait");
    }

    /// `wsp-851`: a seat that parked its own row still holds the claim when the
    /// person is asked; letting go leaves the question open.
    #[test]
    fn a_parked_member_is_still_asked_about_once_its_claim_is_released() {
        let (_env, store) = scratch("parkedclaim");
        held_by_a_parked_member(&store, &[]);
        store.set_claim("m-3", serde_json::json!({ "workspace": "cpd-1" }));
        tick(&store, &Fake::empty(), &mut Pass::new());
        let asked = items(&store);
        assert_eq!(asked.len(), 1, "{asked:?}");

        assert!(store.clear_claim("m-3"));
        tick(&store, &Fake::empty(), &mut Pass::new());
        assert_eq!(items(&store), asked);
    }

    /// `wsp-851`: a seat standing idle on the row it parked keeps the claim
    /// through `wsp unpark`, so the run does not start it: said and asked once,
    /// naming `wsp despawn`, and closed when the claim has ended.
    #[test]
    fn a_member_unparked_while_still_claimed_is_said_and_asked_about() {
        let (_env, store) = scratch("parkedstranded");
        held_by_a_parked_member(&store, &[]);
        store.set_claim("m-3", serde_json::json!({ "workspace": "cpd-1" }));
        let idle = Fake::new(&[("cpd-1", Some(State::Idle))]);
        tick(&store, &idle, &mut Pass::new());
        assert_eq!(items(&store).len(), 1);
        stamped();

        let args = crate::base::args::Args::synth("unpark", &["m-3"], &[]);
        assert_eq!(crate::cmd_task::unpark(&store, &args), 0);
        for _ in 0..3 {
            tick(&store, &idle, &mut Pass::new());
        }
        let said: Vec<String> = stamped().into_iter().filter(|l| l.contains("waits on m-3: unparked")).collect();
        assert!(said.len() == 1 && said[0].contains("wsp despawn m-3"), "{said:?}");
        let asked = items(&store);
        assert!(asked.len() == 1 && asked[0].contains("wsp despawn m-3"), "{asked:?}");
        assert!(store.claims().contains_key("m-3"), "nothing here ends the seat");

        assert!(store.clear_claim("m-3"));
        tick(&store, &idle, &mut Pass::new());
        assert!(items(&store).is_empty(), "{:?}", items(&store));
    }

    /// `wsp-851`: the cut the notice offers moves the row to a group of its
    /// own; once the run is there it waits on it again, and says so again.
    #[test]
    fn a_parked_member_cut_into_a_later_group_is_said_again_there() {
        let (_env, store) = scratch("parkedcut");
        held_by_a_parked_member(&store, &[]);
        tick(&store, &Fake::empty(), &mut Pass::new());
        assert_eq!(said_of_the_parked().len(), 1);

        let args = crate::base::args::Args::synth("worklist", &["cut", "run", "m-3"], &[("why", "not this group")]);
        assert_eq!(crate::cmd_worklist::cut_by(&store, &args, &[], None), 0);
        tick(&store, &Fake::empty(), &mut Pass::new());
        assert!(items(&store).is_empty(), "{:?}", items(&store));

        let mut w = store.worklist("run").unwrap();
        let mut groups = w.groups();
        groups[0].verdict = "passed".into();
        w.set_groups(&groups);
        store.save_worklist(&w).unwrap();
        stamped();
        tick(&store, &Fake::empty(), &mut Pass::new());
        tick(&store, &Fake::empty(), &mut Pass::new());
        let said = said_of_the_parked();
        assert!(said.len() == 1 && said[0].starts_with("run group 2:"), "{said:?}");
        let asked = items(&store);
        assert!(asked.len() == 1 && asked[0].contains("Group 2:"), "{asked:?}");
    }

    /// `wsp-946`: the third member is in `other` too, and that run started it.
    /// Said and asked once, naming the list and the cut; the item closes when
    /// the cut takes the member out of the group.
    #[test]
    fn a_group_held_by_a_member_claimed_by_another_list_is_said_once_until_cut() {
        let (_env, store) = scratch("claimedelsewhere");
        for id in ["m-1", "m-2"] {
            member(&store, id, Status::Review);
            crate::verification::record(&store, id, crate::verification::State::Holds, "it holds", None, None).unwrap();
        }
        let mut t = Task::new("m-3", "m-3");
        t.set_status(Status::Doing);
        t.log(&format!("{} other group 1", crate::cycle::OWNED));
        store.save_task(&t).unwrap();
        let mut other = list(&store, &["m-3"], "claude");
        other.id = "other".into();
        store.save_worklist(&other).unwrap();
        list(&store, &["m-1", "m-2", "m-3"], "claude");
        claim(&store, "m-3", "cpd-1");
        let seats = Fake::new(&[("cpd-1", Some(State::Working))]);
        stamped();

        for _ in 0..3 {
            tick(&store, &seats, &mut Pass::new());
        }
        let said: Vec<String> = stamped().into_iter().filter(|l| l.contains("waits on m-3")).collect();
        assert!(
            said.len() == 1 && said[0].starts_with("run group 1:") && said[0].contains("the other run")
                && said[0].contains("wsp worklist cut run m-3"),
            "{said:?}"
        );
        let asked = items(&store);
        assert!(
            asked.len() == 1 && asked[0].contains("the other run") && asked[0].contains("wsp worklist cut run m-3"),
            "{asked:?}"
        );

        let args = crate::base::args::Args::synth("worklist", &["cut", "run", "m-3"], &[("why", "other has it")]);
        assert_eq!(crate::cmd_worklist::cut_by(&store, &args, &[], None), 0);
        tick(&store, &seats, &mut Pass::new());
        assert!(items(&store).is_empty(), "{:?}", items(&store));
    }

    /// `wsp-946`: while another member is still going the group does not wait on
    /// the claimed one alone, and a claim that ends closes the item.
    #[test]
    fn a_member_claimed_by_another_list_is_asked_about_only_when_it_alone_holds_the_group() {
        let (_env, store) = scratch("claimedalone");
        member(&store, "m-1", Status::Doing);
        let mut t = Task::new("m-3", "m-3");
        t.set_status(Status::Doing);
        t.log(&format!("{} other group 1", crate::cycle::OWNED));
        store.save_task(&t).unwrap();
        list(&store, &["m-1", "m-3"], "claude");
        claim(&store, "m-1", "cpd-2");
        claim(&store, "m-3", "cpd-1");
        let seats = Fake::new(&[("cpd-1", Some(State::Working)), ("cpd-2", Some(State::Working))]);
        tick(&store, &seats, &mut Pass::new());
        assert!(items(&store).is_empty(), "{:?}", items(&store));

        set_status(&store, "m-1", Status::Review);
        crate::verification::record(&store, "m-1", crate::verification::State::Holds, "it holds", None, None).unwrap();
        tick(&store, &seats, &mut Pass::new());
        assert_eq!(items(&store).len(), 1);

        assert!(store.clear_claim("m-3"));
        tick(&store, &seats, &mut Pass::new());
        assert!(items(&store).is_empty(), "{:?}", items(&store));
    }

    /// `wsp-959`: the seat `other` started on the third member claims it again,
    /// which writes a claim line and no start line. Silent before this row.
    #[test]
    fn a_member_reclaimed_by_the_seat_another_list_started_is_still_said_until_cut() {
        let (_env, store) = scratch("claimedagain");
        for id in ["m-1", "m-2"] {
            member(&store, id, Status::Review);
            crate::verification::record(&store, id, crate::verification::State::Holds, "it holds", None, None).unwrap();
        }
        let mut t = Task::new("m-3", "m-3");
        t.set_status(Status::Doing);
        t.log(&format!("{} other group 1", crate::cycle::STARTED_BY));
        t.log("claimed by pane cpd-1 · spawned at sonnet/high");
        t.log(&format!("{} other group 1", crate::cycle::OWNED));
        t.log("claimed by pane cpd-1");
        store.save_task(&t).unwrap();
        list(&store, &["m-1", "m-2", "m-3"], "claude");
        claim(&store, "m-3", "cpd-1");
        let seats = Fake::new(&[("cpd-1", Some(State::Working))]);
        stamped();

        for _ in 0..3 {
            tick(&store, &seats, &mut Pass::new());
        }
        let said: Vec<String> = stamped().into_iter().filter(|l| l.contains("waits on m-3")).collect();
        assert!(said.len() == 1 && said[0].contains("the other run") && said[0].contains("wsp worklist cut run m-3"), "{said:?}");
        assert_eq!(items(&store).len(), 1);

        let args = crate::base::args::Args::synth("worklist", &["cut", "run", "m-3"], &[("why", "other has it")]);
        assert_eq!(crate::cmd_worklist::cut_by(&store, &args, &[], None), 0);
        tick(&store, &seats, &mut Pass::new());
        assert!(items(&store).is_empty(), "{:?}", items(&store));

        // Another seat's claim is a hand claim, not the other list's.
        let mut t = store.find_task("m-3").unwrap();
        t.log("claimed by pane cpd-2, taken up from cpd-1");
        store.save_task(&t).unwrap();
        assert_eq!(claimed_elsewhere(&store, "m-3", "run", &store.claims()), None);
    }

    /// `wsp-959`: a parked member cut out of the group and added back to it
    /// holds it again. Silent before this row: the row's log still carried the
    /// sentence for this group. The groups are written back as the run's own
    /// prerequisite pull writes them; `add` and `mv` refuse the group being run.
    #[test]
    fn a_parked_member_removed_and_added_back_is_said_again() {
        let (_env, store) = scratch("parkedback");
        held_by_a_parked_member(&store, &[]);
        tick(&store, &Fake::empty(), &mut Pass::new());
        assert_eq!(said_of_the_parked().len(), 1);
        let before = store.worklist("run").unwrap().groups();

        let args = crate::base::args::Args::synth("worklist", &["cut", "run", "m-3"], &[("why", "not this group")]);
        assert_eq!(crate::cmd_worklist::cut_by(&store, &args, &[], None), 0);
        tick(&store, &Fake::empty(), &mut Pass::new());
        assert!(items(&store).is_empty(), "{:?}", items(&store));
        stamped();

        let mut w = store.worklist("run").unwrap();
        w.set_groups(&before);
        store.save_worklist(&w).unwrap();
        for _ in 0..3 {
            tick(&store, &Fake::empty(), &mut Pass::new());
        }
        let said = said_of_the_parked();
        assert!(said.len() == 1 && said[0].starts_with("run group 1:") && said[0].contains("wsp unpark m-3"), "{said:?}");
        assert_eq!(items(&store).len(), 1);

        let args = crate::base::args::Args::synth("unpark", &["m-3"], &[]);
        assert_eq!(crate::cmd_task::unpark(&store, &args), 0);
        tick(&store, &Fake::empty(), &mut Pass::new());
        assert!(items(&store).is_empty(), "{:?}", items(&store));
    }

    /// `wsp-959`: a row that has left the group may be started by another list.
    /// That start stays the last line of its log, which is what the run and the
    /// room read as a start in flight, whether the tick that sees the row gone
    /// comes before the start or after it.
    #[test]
    fn a_row_that_left_the_group_keeps_another_lists_start_as_its_last_line() {
        for ticked_first in [true, false] {
            let (_env, store) = scratch(&format!("leftstarted{ticked_first}"));
            held_by_a_parked_member(&store, &[]);
            tick(&store, &Fake::empty(), &mut Pass::new());
            let args = crate::base::args::Args::synth("worklist", &["cut", "run", "m-3"], &[("why", "other has it")]);
            assert_eq!(crate::cmd_worklist::cut_by(&store, &args, &[], None), 0);
            if ticked_first {
                tick(&store, &Fake::empty(), &mut Pass::new());
            }

            let mut t = store.find_task("m-3").unwrap();
            t.set_status(Status::Doing);
            t.log(&format!("{} other group 1", crate::cycle::STARTED_BY));
            store.save_task(&t).unwrap();
            for _ in 0..2 {
                tick(&store, &Fake::empty(), &mut Pass::new());
            }
            let log = store.find_task("m-3").unwrap().section("Log").unwrap();
            assert!(log.lines().last().unwrap().contains(crate::cycle::STARTED_BY), "{ticked_first}: {log}");
            assert_eq!(log.matches("no longer in the group").count(), usize::from(ticked_first), "{log}");
        }
    }

    /// **A verifier that blocked is named as the block, not as a missing
    /// verdict (`wsp-180`).** The reconciler went on logging *no verifier has
    /// recorded a verdict* every minute over a verifier that had recorded one —
    /// a block — because [`crate::cycle::verified`] counts only a review or a
    /// done. The barrier does wait on it; what was wrong was what it said.
    #[test]
    fn a_barrier_held_by_a_blocked_verifier_names_the_block() {
        let (env, store) = scratch("barrierblocked");
        landed_member(&env, &store, false);
        // The pass opens on the landing the tick records, and blocks; the
        // member is then put back at review by hand with nothing new landed —
        // a governor who has not yet decided whether the finding stands.
        tick(&store, &Fake::empty(), &mut Pass::new());
        let _ = stamped();
        let blocked = crate::verification::record(&store, "m-1", crate::verification::State::Blocks, "it does not hold", None, None).unwrap();
        assert!(blocked.read.is_some(), "the pass reads the landing the tick recorded before opening it");
        // Past a second boundary, so the hand move is unambiguously later than
        // the verdict: the answer must come from the commits, not the clock.
        std::thread::sleep(std::time::Duration::from_millis(1100));
        set_status(&store, "m-1", Status::Review);
        let moved = store.find_task("m-1").unwrap().updated;

        tick(&store, &Fake::empty(), &mut Pass::new());
        let said = stamped();
        assert!(
            said.iter().any(|l| l.contains("waits on m-1") && l.contains("its verifier blocked") && l.contains("sent back or answered?")),
            "{said:?}"
        );
        assert!(!said.iter().any(|l| l.contains("no verifier has recorded a verdict")), "{said:?}");

        // `wsp-212`: and the seat is told, once, not only `cycle.log` — and
        // the record of having told it does not move the member, which for a
        // member with no landing would itself buy a verifier.
        let heard = governed();
        assert_eq!(heard.iter().filter(|t| t.contains("barrier waits on m-1") && t.contains("blocked")).count(), 1, "{heard:?}");
        assert_eq!(store.find_task("m-1").unwrap().updated, moved, "telling the seat is not the member moving");
        let mut t = store.find_task("m-1").unwrap();
        t.log("Governor: looking at it");
        t.touch();
        store.save_task(&t).unwrap();
        tick(&store, &Fake::empty(), &mut Pass::new());
        let heard = governed();
        assert!(!heard.iter().any(|t| t.contains("barrier waits on m-1")), "one verdict is told once, a note in between or not: {heard:?}");
        assert!(stamped().iter().any(|l| l.contains("sent back or answered?")), "while cycle.log goes on saying it");
    }

    /// **`wsp-334`: a block the member answered is not "unanswered".** wsp-331
    /// landed a fix after its block and returned to review, and the governor was
    /// told nothing was coming while a fresh verifier was owed.
    #[test]
    fn a_block_answered_by_a_landing_and_a_return_to_review_is_not_told_as_unanswered() {
        let (env, store) = scratch("barrieranswered");
        landed_member(&env, &store, false);
        tick(&store, &Fake::empty(), &mut Pass::new());
        let _ = stamped();
        crate::verification::record(&store, "m-1", crate::verification::State::Blocks, "it does not hold", None, None).unwrap();
        let mut t = store.find_task("m-1").unwrap();
        t.log(&format!("{LANDED} c9a5c581639b54db01dbb88ff344c8892baca5e7 on master"));
        t.log("review: answered the finding");
        t.set_status(Status::Review);
        store.save_task(&t).unwrap();
        let _ = governed();

        // The notice as it reads before the step has opened the pass the
        // answer is owed — the tick's step opens it first when nothing holds it
        // back, and a check gate or the seat's cap can.
        let w = store.worklist("run").unwrap();
        let pos = worklist::position(&store, &w, Reading::Landed);
        assert!(pos.at_barrier());
        skipped(&store, &w, 1, &pos);
        let heard = governed();
        assert!(!heard.iter().any(|t| t.contains("barrier waits on m-1")), "{heard:?}");
        let said = stamped();
        assert!(said.iter().any(|l| l.contains("m-1 has answered it") && l.contains("fresh verifier is owed")), "{said:?}");
        assert!(!said.iter().any(|l| l.contains("sent back or answered?")), "{said:?}");
    }

    /// **The reconciler's lines go in `cycle.log`, and that is not the same as
    /// "through stdout".** Found by reading `daemon.log` after installing: every
    /// repair was logging into launchd's file, so a governor opening
    /// `cycle.log` after an agent died saw nothing and the reconciler read as
    /// silent — which is the whole failure this row was filed for, in the place
    /// it was least wanted.
    ///
    /// Asserted against the file rather than against the in-memory record,
    /// because the in-memory record is written by both paths and cannot tell
    /// them apart.
    #[test]
    fn a_repair_lands_in_cycle_log_itself_and_not_only_on_stdout() {
        let (_env, store) = scratch("cyclelog");
        member(&store, "m-1", Status::Doing);
        list(&store, &["m-1"], "claude");
        store.set_claim("m-1", serde_json::json!({ "workspace": "cpd-1" }));
        store.set_binding("cpd-1", serde_json::json!({ "task_id": "m-1" }));

        tick(&store, &Fake::new(&[("cpd-1", Some(State::Gone))]), &mut Pass::new());

        let log = std::fs::read_to_string(store.state_file("cycle.log")).unwrap_or_default();
        assert!(
            log.contains("reads gone"),
            "the file a governor reads for a run's history has to carry it: {log:?}"
        );
    }

    /// `wsp-218`: every list that ever finished stays `done`, and the tick read
    /// each one in full — `position` and every task — to find no check. A done
    /// list is skipped unless a barrier row of its own still holds a claim, and
    /// a list that can still move is read whatever the claims say.
    #[test]
    fn the_tick_skips_a_done_list_with_no_check_standing_and_still_reads_a_running_one() {
        let (_env, store) = scratch("doneskip");
        member(&store, "m-1", Status::Review);
        let mut w = list(&store, &["m-1"], "claude");
        let none = crate::cycle::lists_with_a_barrier_claim(&store);
        assert!(none.is_empty(), "no claim, no list to name");

        assert!(a_finished_checks_list_is_read(&w, &none), "a running list is read with no claim at all");
        w.set_status(WorklistStatus::Held);
        assert!(a_finished_checks_list_is_read(&w, &none), "and so is a held one");
        w.set_status(WorklistStatus::Done);
        assert!(!a_finished_checks_list_is_read(&w, &none), "a done list with nothing standing is not");

        let mut check = Task::new("Barrier: run group 1", "b-1");
        check.tags = vec![crate::cycle::BARRIER_TAG.into()];
        check.set_status(Status::Review);
        store.save_task(&check).unwrap();
        // A claim on an ordinary member names no list: only a barrier row does.
        store.set_claim("m-1", serde_json::json!({ "workspace": "w0" }));
        assert!(!a_finished_checks_list_is_read(&w, &crate::cycle::lists_with_a_barrier_claim(&store)));
        store.set_claim("b-1", serde_json::json!({ "workspace": "w" }));
        let claimed = crate::cycle::lists_with_a_barrier_claim(&store);
        assert!(a_finished_checks_list_is_read(&w, &claimed), "the closing pass's own check is still found and ended");
        assert!(!claimed.contains("other"), "and only its own list is named");
    }

    /// The reconciler's second loop reaches a **held** list. This is the shape
    /// of the bug installing found: `last_barrier_left_behind` was widened to
    /// end a check behind a held run's position, and the loop that calls it
    /// still filtered to running lists, so the widened half was never asked.
    ///
    /// A predicate nothing calls is not a predicate, and a caller that silently
    /// narrows its callee's scope is worse than one that does not — the second
    /// is a bug in one place and the first reads as done.
    #[test]
    fn a_held_lists_finished_barrier_check_is_ended_by_a_tick() {
        let (_env, store) = scratch("heldcheck");
        member(&store, "m-1", Status::Review);
        member(&store, "m-2", Status::Review);
        let mut w = list(&store, &["m-1", "m-2"], "claude");
        let mut g = w.groups();
        g[0].verdict = "passed".into();
        w.set_groups(&g);
        store.save_worklist(&w).unwrap();
        let mut check = Task::new("Barrier: run group 1", "b-1");
        check.tags = vec![crate::cycle::BARRIER_TAG.into()];
        check.set_status(Status::Review);
        store.save_task(&check).unwrap();
        store.set_claim("b-1", serde_json::json!({ "workspace": "w" }));
        // Held at group 2's barrier: nothing more starts, and group 1's check
        // has run and been passed.
        let mut w = store.worklist("run").unwrap();
        w.set_status(WorklistStatus::Held);
        store.save_worklist(&w).unwrap();

        tick(&store, &Fake::empty(), &mut Pass::new());
        assert_eq!(
            crate::cycle::tests::ENDED.with(|e| e.borrow_mut().drain(..).collect::<Vec<_>>()),
            vec!["b-1".to_string()],
            "a held run's finished barrier check is ended, not left standing"
        );
    }

// ---- the whole thing, end to end ------------------------------------

    /// The row's done-when, as a test: **a member's agent is killed mid-group
    /// and the run reaches its barrier anyway**, with no verb anywhere.
    ///
    /// Not the four repairs tested separately — the claim this row makes is that
    /// together they move a run that would otherwise have stood still. Nothing
    /// between the kill and the barrier is a person: every step below is one
    /// tick, and the only thing a person did was kill the process.
    #[test]
    fn a_run_whose_member_agent_is_killed_mid_group_reaches_its_barrier_without_a_verb() {
        let (env, store) = scratch("endtoend");
        let repo = repo(&env, &store);
        crate::testkit::repo(&repo);
        git_in(&repo, &["commit", "--quiet", "--allow-empty", "-m", "first"]);
        member(&store, "m-1", Status::Todo);
        member(&store, "m-2", Status::Todo);
        list(&store, &["m-1", "m-2"], "claude");

        // Group 1 starts. Both members claim, both seats are working.
        tick(&store, &Fake::empty(), &mut Pass::new());
        assert_eq!(spawned().len(), 2, "wsp runs the group");
        claim(&store, "m-1", "cpd-1");
        claim(&store, "m-2", "cpd-2");

        // **m-1's agent is killed.** Its seat still holds the claim, its row
        // still says `doing`, and every reading of the run agrees it is going.
        let going = Fake::new(&[("cpd-1", Some(State::Gone)), ("cpd-2", Some(State::Working))]);
        tick(&store, &going, &mut Pass::new());
        assert!(member_told().is_empty(), "a gone seat cannot hear a tell");
        assert!(barriers(&store).is_empty(), "and nothing is passed over it");
        assert_eq!(
            crate::cycle::tests::ENDED.with(|e| e.borrow_mut().drain(..).collect::<Vec<_>>()),
            vec!["m-1".to_string()],
            "the agent that exited is ended on the first tick, and the run takes the member again on the same branch and tree"
        );
        store.clear_claim("m-1");
        store.clear_binding("cpd-1");
        let _ = spawned();
        tick(&store, &Fake::empty(), &mut Pass::new());
        assert!(
            crate::cycle::tests::SPAWNED.with(|s| s.borrow().iter().any(|(id, _)| id == "m-1")),
            "and the member starts again, on the branch and tree named after it"
        );

        // Both finish and land. Nobody runs `wsp land` on either: the landing is
        // recorded by the repair that notices the branch reached the trunk, and
        // the verifier starts on that recording.
        for m in ["m-1", "m-2"] {
            git_in(&repo, &["checkout", "--quiet", "-b", m]);
            git_in(&repo, &["commit", "--quiet", "--allow-empty", "-m", "work"]);
            git_in(&repo, &["checkout", "--quiet", "master"]);
            git_in(&repo, &["merge", "--ff-only", "--quiet", m]);
            set_status(&store, m, Status::Review);
        }
        let _ = spawned();
        tick(&store, &Fake::empty(), &mut Pass::new());
        assert_eq!(verifiers(&store).len(), 2, "each member gets its verifier, on the recorded landing");
        for m in verifiers(&store) {
            crate::verification::record(&store, &m, crate::verification::State::Holds, "holds", None, None).unwrap();
        }
        let _ = spawned();

        // The barrier opens — but not while a member's seat still reads working,
        // which is the condition wsp-164 exists for.
        tick(&store, &Fake::new(&[("cpd-2", Some(State::Working))]), &mut Pass::new());
        assert!(barriers(&store).is_empty(), "a member still working holds the barrier");

        tick(&store, &Fake::empty(), &mut Pass::new());
        assert_eq!(barriers(&store).len(), 1, "and it opens once every pane is quiet");

        // And the pass ends what the group opened. The claims put back above
        // stand for agents this run started; after it, none of them is standing.
        let mut w = store.worklist("run").unwrap();
        let mut g = w.groups();
        g[0].verdict = "passed".into();
        w.set_groups(&g);
        store.save_worklist(&w).unwrap();
        claim(&store, "m-1", "cpd-1");
        claim(&store, "m-2", "cpd-2");
        let _ = crate::cycle::tests::ENDED.with(|e| e.borrow_mut().drain(..).collect::<Vec<_>>());
        crate::cycle::end_group(&store, &crate::cycle::tests::Exits, &w, 1);
        let standing = crate::cycle::tests::ENDED.with(|e| e.borrow().clone());
        assert!(
            standing.contains(&"m-1".to_string()) && standing.contains(&"m-2".to_string()),
            "the pass ends the group's own agents: {standing:?}"
        );
    }

    /// The members with a pass still reading (`wsp-188`).
    pub fn verifiers(store: &Store) -> Vec<String> {
        store
            .tasks()
            .into_iter()
            .filter(|t| crate::verification::passes(t).last().is_some_and(|p| p.state == crate::verification::State::Running))
            .map(|t| t.id)
            .collect()
    }

    /// Every barrier check the run has opened, on any group of any list —
    /// entries since `wsp-230`, never rows.
    pub fn barriers(store: &Store) -> Vec<String> {
        store
            .worklists()
            .iter()
            .flat_map(|w| w.groups().into_iter().enumerate().flat_map(|(i, g)| g.checks.into_iter().map(move |c| (i, c))).map(|(i, c)| format!("{} {} {}", w.id, i + 1, c.at)).collect::<Vec<_>>())
            .collect()
    }

    pub fn set_status(store: &Store, id: &str, status: Status) {
        let mut t = store.find_task(id).unwrap();
        t.set_status(status);
        t.touch();
        store.save_task(&t).unwrap();
    }

    // ---- the gate the daemon asks ----------------------------------------

    /// A fresh pass is due at once — a daemon started by hand is normally
    /// started because something is already wrong — and then not again until the
    /// interval has passed. Tested against a supplied clock rather than a
    /// waited one, so it costs no second and cannot flake.
    #[test]
    fn the_reconciler_runs_at_once_and_then_on_its_own_interval() {
        assert!(Pass::new().due(0), "a daemon started by hand is started because something is wrong");
        let (_env, store) = scratch("due");
        let mut p = Pass::new();
        tick(&store, &Fake::empty(), &mut p);
        let now = util::epoch_secs();
        assert!(!p.due(now), "and not again a second later");
        assert!(p.due(now + EVERY), "but after its interval");
    }
}#[cfg(test)]
mod fd_tests {
    fn fds() -> usize {
        std::fs::read_dir("/dev/fd").map(|d| d.count()).unwrap_or(0)
    }

    /// wsp-770: a test's in-process manager ended with its state, so a suite
    /// of them does not hold ~10 fds each until the process ends (a 256-fd
    /// seat ran out: `unable to open database file`). Under the env lock only
    /// tests that took [`util::isolated`] start one, so the count is exact.
    #[test]
    fn an_in_process_manager_ends_with_the_state_it_served() {
        let first = wsp_base::util::isolated("fd-manager-a");
        wsp_wire::host_inproc::reach(&first.state()).unwrap();
        let first_state = first.state();
        assert!(wsp_wire::host_inproc::beating(&first_state).is_some());
        drop(first);
        let second = wsp_base::util::isolated("fd-manager-b");
        wsp_wire::host_inproc::reach(&second.state()).unwrap();
        // Not a count of every manager in the process: a test beside this one
        // that took no isolation may hold its own (wsp-1214).
        assert!(wsp_wire::host_inproc::beating(&first_state).is_none(), "the first state's manager was stopped");
        assert!(wsp_wire::host_inproc::beating(&second.state()).is_some(), "the second state's is served");
    }

    /// wsp-770: the orders test db closes its fds when dropped.
    #[test]
    fn the_orders_test_db_closes_its_fds_when_dropped() {
        let dir = std::env::temp_dir().join(format!("wsp-fd-db-{}", std::process::id()));
        let before = fds();
        for _ in 0..60 {
            drop(crate::orders::tests::db(&dir, wsp_server::Mode::default()));
        }
        let after = fds();
        let _ = std::fs::remove_dir_all(&dir);
        // Other tests run beside this one, so allow their few; a leak is 60+.
        assert!(after < before + 40, "fds {before} -> {after}");
    }

}

// ---- the agent seat's keep-alive (wsp-878) --------------------------------

#[cfg(test)]
mod agent_seat_keepalive {
    use crate::cycle::Seats;
    use crate::place::State;
    use crate::repair::agent_seat_tick;
    use crate::repair::tests::stamped;
    use crate::store::Store;

    /// A login, with the hub connection on or off.
    struct Hub(bool);

    impl crate::addon::SharedWork for Hub {
        fn user(&self) -> Option<String> {
            Some("jesper".into())
        }
        fn active(&self, _: &Store) -> bool {
            self.0
        }
    }

    /// Seats whose state the test sets, which records the endings it is asked for.
    #[derive(Default)]
    struct AgentPanes {
        states: std::cell::RefCell<std::collections::BTreeMap<String, State>>,
        gone: std::cell::RefCell<Vec<String>>,
        ended: std::cell::RefCell<Vec<String>>,
    }

    impl Seats for AgentPanes {
        fn state(&self, seat: &str) -> Option<State> {
            self.states.borrow().get(seat).copied()
        }
        fn absent(&self, seat: &str) -> bool {
            self.gone.borrow().iter().any(|s| s == seat)
        }
        fn end_when_idle(&self, _: &Store, seat: &str) -> Result<(), String> {
            self.ended.borrow_mut().push(seat.to_string());
            Ok(())
        }
    }

    fn agent_starts() -> Vec<String> {
        crate::cycle::tests::AGENT_STARTS.with(|s| s.borrow_mut().drain(..).collect())
    }

    /// What `wsp agent seat --key` does when it gets its pane up: begins on
    /// the key, records the pane, and seats it.
    fn started(store: &Store, key: &str, pane: &str, panes: &AgentPanes) {
        assert!(wsp_store::agent_seat::begin(store, key));
        assert!(wsp_store::agent_seat::opened(store, key, pane));
        wsp_store::agent_seat::seat(store, pane);
        panes.states.borrow_mut().insert(pane.to_string(), State::Idle);
    }

    #[test]
    fn an_enabled_agent_is_owed_one_seat_reseated_when_it_ends_and_ended_when_not_owed() {
        let store = crate::testkit::store("agent-keepalive");
        let panes = AgentPanes::default();
        agent_starts();
        stamped();

        // Disabled, or no login: nothing owed, nothing started.
        agent_seat_tick(&store, &panes);
        assert!(agent_starts().is_empty());
        wsp_store::agent_seat::update_setting(&store, |s| s.enabled = true).unwrap();
        agent_seat_tick(&store, &panes);
        assert!(agent_starts().is_empty(), "no login: not owed");

        let hub = crate::addon::scoped(std::sync::Arc::new(Hub(true)));
        agent_seat_tick(&store, &panes);
        let first = agent_starts();
        assert_eq!(first.len(), 1, "one start");
        agent_seat_tick(&store, &panes);
        assert!(agent_starts().is_empty(), "a pass while the start runs starts nothing twice");
        started(&store, &first[0], "cpd-1", &panes);
        assert!(!wsp_store::agent_seat::begin(&store, &first[0]), "a replayed start begins nothing");
        agent_seat_tick(&store, &panes);
        assert!(agent_starts().is_empty(), "a live seat is left alone");

        // The seat ends: the record is cleared and one start goes out in the same pass.
        panes.states.borrow_mut().remove("cpd-1");
        panes.gone.borrow_mut().push("cpd-1".into());
        agent_seat_tick(&store, &panes);
        let second = agent_starts();
        assert_eq!(second.len(), 1, "reseated within a tick");
        assert!(stamped().iter().any(|l| l.contains("the agent seat cpd-1 reads gone")));
        started(&store, &second[0], "cpd-2", &panes);

        // A pane nobody can read is left alone.
        panes.states.borrow_mut().remove("cpd-2");
        agent_seat_tick(&store, &panes);
        assert!(agent_starts().is_empty());
        assert_eq!(wsp_store::agent_seat::read(&store).map(|s| s.pane).as_deref(), Some("cpd-2"));
        panes.states.borrow_mut().insert("cpd-2".into(), State::Working);

        // The hub connection goes off: the seat is ended at its next idle, the record cleared.
        drop(hub);
        let _off = crate::addon::scoped(std::sync::Arc::new(Hub(false)));
        agent_seat_tick(&store, &panes);
        assert_eq!(*panes.ended.borrow(), vec!["cpd-2".to_string()]);
        assert_eq!(wsp_store::agent_seat::read(&store), None);
        agent_seat_tick(&store, &panes);
        assert!(agent_starts().is_empty() && panes.ended.borrow().len() == 1, "ended once, nothing started");
    }

    #[test]
    fn an_agent_seat_reading_empty_waits_its_ticks_and_its_shell_is_closed() {
        let store = crate::testkit::store("agent-keepalive-empty");
        let panes = AgentPanes::default();
        let _hub = crate::addon::scoped(std::sync::Arc::new(Hub(true)));
        wsp_store::agent_seat::update_setting(&store, |s| s.enabled = true).unwrap();
        agent_starts();
        agent_seat_tick(&store, &panes);
        let key = agent_starts().remove(0);
        started(&store, &key, "cpd-5", &panes);
        panes.states.borrow_mut().insert("cpd-5".into(), State::Empty);
        agent_seat_tick(&store, &panes);
        assert!(agent_starts().is_empty(), "one empty reading is between agents");
        agent_seat_tick(&store, &panes);
        assert_eq!(agent_starts().len(), 1, "the second is an end");
        assert_eq!(*panes.ended.borrow(), vec!["cpd-5".to_string()], "and the empty pane is closed");
    }
}
