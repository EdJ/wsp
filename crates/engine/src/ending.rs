//! A member whose verification holds has its agent ended. `wsp-193`.
//!
//! Ed, 2026-10-06: once a member's verification is complete and agreed, nothing
//! ended its agent. The member's pane and the verifier's stayed open until
//! somebody closed them by hand — every member of every group, every night.
//!
//! # The trigger, and why it is the verdict and not the row
//!
//! The member is at `review`, still holds its claim, and the newest pass in
//! its `## Verification` section holds, on the commit it last landed. A pass
//! still running, a blocks, a superseded pass, or a holds on a commit a later
//! landing moved past are all "not yet". `review` alone is not enough: a
//! member at `review` with no verdict yet is the agent a blocks verdict sends
//! work back to, and ending it would throw away the context the fix is made
//! from.
//!
//! The verdict is read through [`crate::verification::latest`], `wsp-188`'s
//! record, and nowhere else. The verifier's pane is `wsp-188`'s too:
//! [`crate::cycle::passes_finished`] ends every pass with its verdict in, once,
//! and runs before [`tick`] in the same repair pass — so this module ends the
//! member and only the member. What it lends the verifier's ending is the
//! confirmation: [`verifier_pids`] before the despawn and [`confirm_gone`]
//! after it, read through the same [`Seats`], so a pass is `ended` on the same
//! evidence a member is.
//!
//! # What is never ended, and how each is read
//!
//! - **A seat in a turn, on a prompt, or behind its own open `wsp ask`.** That
//!   is [`crate::waiting::reading`] — the one reading every other reader asks —
//!   plus the plain fact of a turn in flight, which `waiting` deliberately does
//!   not count as waiting. Checked again on the next tick, and said nowhere: it
//!   passes on its own.
//! - **A seat a person has typed to, where no verdict holds.** A turn that
//!   began since the member reviewed or landed is somebody using the agent, and
//!   the agent is theirs to end. Read through [`Seats::turn_began_since`], which
//!   is the manager's folded `turn` and `order.acked` facts, and **a seat
//!   nothing was heard of holds too** — the cost of holding is a pane left
//!   open, the cost of guessing is a conversation a person was in.
//! - **A governor seat.** Whatever row it is bound to, a seat in
//!   `governors.json` is a post, and ending it is a reseat nobody asked for.
//!
//! The three that will not pass by themselves — typed, governor, and a seat
//! with no pid to confirm by — are said once on the row and in `cycle.log`,
//! so a pane left open has a sentence beside it saying why.
//!
//! **Once a verifier holds, neither doubt nor typing leaves a seat with no
//! end** (`wsp-333` for a retro row, `wsp-799` for every row). A seat nothing
//! was heard of is ended on the next tick, and one a turn began at since the
//! verdict is kept until [`VERDICT_KEPT_SECS`] past it, said with that time,
//! and ended then.
//!
//! # Ended means gone
//!
//! `wsp despawn` closes the seat and releases the claim, and an agent was
//! found alive at `ppid=1` after exactly that, still holding a conversation Ed
//! was in. So the agent's whole process tree is read **before** the despawn —
//! afterwards the parent links are gone — and the ending is recorded only once
//! none of it is running. A seat with no pid to read is not ended at all:
//! nothing could confirm it.
//!
//! The record is one line on the member's `## Log`, [`ENDED`] and the commit.
//! A despawn that fails, or leaves a pid running, is [`NOT_ENDED`] on the row,
//! a line in `cycle.log` and one sentence to the governor — and **not retried
//! on the next tick**, which is `wsp-176`'s shape: a failure tried once a
//! minute is a governor told once a minute about one pane.
//!
//! The row stays at `review`. Ending its agent is not `done`, which is Ed's.
//!
//! # Settled without a verdict, and the leg-run row's first seat (`wsp-336`)
//!
//! Ed, 2026-11-02: seventeen idle panes, sixteen of them members whose rows had
//! been at `review` for days. `wsp-193` only looked at members of a list that
//! was still open and only on a verdict, so a member of a **finished list**, of
//! a group run by hand, or of no list at all was nobody's to end.
//!
//! A member is also settled **with no pass at all** when it is landed (the
//! trunk has its commits), no verifier is owed — it is in no open list's group
//! that wsp runs — and [`SETTLE_GRACE_SECS`] have gone by since it landed and
//! reviewed, so a person reading the row has time to type to the agent first.
//! A member with a pass that does not hold keeps its pane whatever the list
//! says: a blocks verdict is answered from that context.
//!
//! The seat is the binding's, or — where a reaped binding left only the claim —
//! the seat of the agent the claim names.
//!
//! **A row run as legs has no member seat to end.** It has the seat that staged
//! it: the agent ran `wsp leg add`, `wsp release <row>` and stopped, and the
//! pane stayed, unbound. `wsp release` writes [`HANDED`] on the row before it
//! drops the binding, and [`original_seats`] ends that pane once every leg is
//! `done` or `skipped` and the row is landed — by the same rules and the same
//! confirmation as a member's, a verdict's end for a typed-to seat included
//! (`wsp-1205`).
//!
//! # An accepted exit ends its seat in the same call (`wsp-615`, E4)
//!
//! `wsp submit` (docs/exit-packet.md) is a seat's way out, and once its exit is
//! accepted the seat has nothing left to do: a **member's**, a **verifier's**
//! and a **barrier check's** alike. The submit records the seat ([`exited`]) and
//! from that call on it holds no place under the cap ([`exited_seats`], read by
//! [`crate::room`]); it is ended at its `Stop` by a helper the submit leaves
//! behind, and by the next tick where that helper is not there ([`end_exit`]).
//! The rules are this module's: never a governor seat, never one a turn began at
//! since the exit, its pids read before the despawn and confirmed gone after
//! it, the tree kept. Ended or left, it is said once on the row.
//!
//! **One ending per seat.** The record is taken before the verdict or the
//! `go`/`hold` moves anything, and from then the older endings of a verifier
//! ([`crate::cycle::passes_finished`]), of a check
//! ([`crate::cycle::checks_finished`], `go`'s `--end-check-seat` helper) and of
//! a member ([`tick`]'s own) step aside for it ([`exit_owns`]). The exit's
//! ending writes what theirs would: a verifier's goes through
//! [`crate::cycle::end_passes_keeping`], so the pass gets its end and spend; a
//! check's marks its barrier entry ended. A seat already gone or already
//! ended is said and forgotten, not read again every tick.
//!
//! **A member's seat is ended at submit, not held until the verdict** — Ed's
//! decision D1 (2026-11-12, docs/exit-packet.md §10). A blocks verdict starts
//! a rework seat from the verdict's `sent back:` reason, so the context the
//! held seat would have kept is not what a rework is made from; a seat held
//! until its verdict held a place under the cap for the whole verification.
//! The `handed`/`holds` endings above stay for rows that reach review without
//! `submit`. A `not held` exit with a decision ask ends its seat too (D3): the
//! answer reopens the row, with the answer as its `sent back:` reason, on a
//! fresh seat ([`crate::cmd_submit::answered`]).

use crate::cycle::Seats;
use crate::model::{Status, Task, Worklist, WorklistStatus};
use crate::place::State;
use crate::store::Store;
use crate::util;

/// The line on a member's row saying its agent was ended, and on which verdict.
pub const ENDED: &str = "ended: verification holds at";

/// The line on a member's row saying an ending was tried and failed.
const NOT_ENDED: &str = "wsp: could not end";

/// The line on a member's row saying its agent is being left running for a
/// reason that will not pass by itself.
const LEFT: &str = "wsp: verification holds and the agent is left running —";

/// The line on a row saying its agent is kept, until a set time, for
/// whoever typed to it after the verdict. Not [`LEFT`]: it has an end.
const KEPT: &str = "wsp: verification holds and the agent is kept —";

/// [`LEFT`] and [`KEPT`] for a member handed to a verifier that has not
/// judged: no verdict holds yet, and the line must not say one does.
const LEFT_HANDED: &str = "wsp: the member is handed to its verifier and the agent is left running —";
const KEPT_HANDED: &str = "wsp: the member is handed to its verifier and the agent is kept —";

/// The line on a member's row saying its verifier's pane is left running.
const VERIFIER_LEFT: &str = "wsp: the verifier is left running —";

/// The line `wsp release` writes on a staged row for the seat that handed it to
/// its legs, followed by the seat. Read by [`original_seats`].
pub const HANDED: &str = "wsp: seat";
const HANDED_TAIL: &str = "handed the row to its legs";

/// The line saying that seat was ended once the last leg had ended and the row
/// had landed.
const ORIGINAL_ENDED: &str = "wsp: original seat";
const ORIGINAL_ENDED_TAIL: &str = "ended — the last leg ended and the row is landed";
const ORIGINAL_NOT_ENDED: &str = "wsp: could not end original seat";

/// The line on a member's row saying its agent was ended with no verdict to
/// wait for: it is landed and no verifier is owed.
pub const SETTLED: &str = "ended: landed, no verifier owed, at";

/// The line on a member's row saying its agent was ended when its verifier
/// started in its tree (`wsp-430`): the seat does not stand while it reads.
pub const HANDED_OVER: &str = "ended: handed to its verifier at";

/// How long a landed member with no verifier owed is left before its agent is
/// ended: the person's chance to type to it first.
const SETTLE_GRACE_SECS: i64 = if cfg!(test) { 0 } else { 300 };

/// The tag a retro row is filed with. It says what a row is about, not that it
/// is a retro run: [`retro_of`] says that.
pub(crate) const RETRO_TAG: &str = "retro";

/// The list `t` is a retro run of, whose work is that retro record and no
/// commit: the list's `retro:` line names it. A run's seat has one job, a
/// `wsp retro done`, so nobody is owed anything at it afterwards. The tag does not say it, since
/// code rows about retros carry it too (`wsp-781`). A run another replaced has
/// lost that line, but it stays a retro run: the list's log still says it was
/// started there (`timing retro — ROW on …`), and a row with the tag and that
/// log line is read as one (`wsp-806` d1 left it an ordinary row).
pub(crate) fn retro_of(store: &Store, t: &Task) -> Option<String> {
    let lists = store.worklists();
    if let Some(w) = lists.iter().find(|w| w.retro.as_ref().is_some_and(|(_, r)| *r == t.id)) {
        return Some(w.id.clone());
    }
    if !t.tags.iter().any(|g| g == RETRO_TAG) {
        return None;
    }
    let started = format!("timing retro — {} on ", t.id);
    lists.into_iter().find(|w| w.body.contains(&started)).map(|w| w.id)
}

/// How long after its verdict a seat that a turn began at is kept for whoever
/// is using it, before it is ended all the same (`wsp-333`, `wsp-799`).
/// compound-react-040's seat (cpd-115) stood 6h44m past its verdict, and
/// wsp-309's (cpd-157) 2h21m, because "cannot say whether anybody has typed
/// to it" held them with no end.
pub const VERDICT_KEPT_SECS: i64 = 60 * 60;

/// How long a despawned agent's processes are given to exit before the ending
/// is called failed. `compound`'s own `stop` already waits out `TERM` and sends
/// `KILL`, so this is the margin after that, not the whole grace.
const GONE_WITHIN_MS: u64 = 5_000;

/// How long a pid the despawn left running gets after `SIGTERM`, and then after
/// `SIGKILL`, before [`confirm_gone`] says it survived.
const TERM_WITHIN_MS: u64 = 3_000;
const KILL_WITHIN_MS: u64 = 2_000;

/// A verification that holds and still stands — the trigger.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Holds {
    /// The commit the verifier read, which is what the ending is recorded
    /// against: a later landing is a new verdict, and a new ending.
    pub commit: String,
    /// When the verdict was recorded. A turn since then is somebody's.
    pub at: i64,
    /// Whether a verdict stands behind this. `false` is a member that is landed
    /// with no verifier owed, settled by the grace instead of by a verdict.
    pub verdict: bool,
    /// A verifier's pass is open on the member's work: its seat is ended now and
    /// its **tree kept**, which the verifier reads in (`wsp-430`).
    pub handed: bool,
}

impl Holds {
    /// The row's record that this was ended, and what [`ended`] looks for.
    fn ended_line(&self) -> String {
        match (self.handed, self.verdict) {
            (true, _) => format!("{HANDED_OVER} {}", self.commit),
            (false, true) => format!("{ENDED} {}", self.commit),
            (false, false) => format!("{SETTLED} {}", self.commit),
        }
    }

    /// The line that says the agent is left running: it says "verification
    /// holds" only where a verdict does.
    fn left_line(&self) -> &'static str {
        if self.handed { LEFT_HANDED } else { LEFT }
    }

    /// The line that says the agent is kept for whoever typed to it.
    fn kept_line(&self) -> &'static str {
        if self.handed { KEPT_HANDED } else { KEPT }
    }

    /// The reason, as a clause in a sentence.
    fn because(&self) -> String {
        match (self.handed, self.verdict) {
            (true, _) => format!("its verifier has the work at {}", self.commit),
            (false, true) => format!("verification holds at {}", self.commit),
            (false, false) => format!("it is landed at {} and no verifier is owed", self.commit),
        }
    }
}

/// The member's newest verification, if it holds and nothing has moved past it.
///
/// **The one place this module reads a verdict.** A pass at `holds` whose
/// `read` (or the commit its hold landed) is not the member's latest landing was overtaken by one: that landing
/// has not been read, and it is a new verdict that ends the agent, if any does.
/// The time is the pass's `decided`; a pass written before `decided` existed
/// falls back to when it was opened, which only widens what counts as typed.
fn holds(tasks: &[Task], member: &Task) -> Option<Holds> {
    use crate::verification::{latest, same_commit, State as Verdict};
    let p = latest(tasks, &member.id)?;
    if p.state != Verdict::Holds {
        return None;
    }
    let now = crate::repair::landed(member);
    // A hold that rebased onto a moved trunk landed the work it read under a
    // new commit, which the pass names (`wsp-853`): not a later landing.
    if let (Some(read), Some(now)) = (p.own(), now.as_deref()) {
        if !same_commit(read, now) && !p.landed.as_deref().is_some_and(|l| same_commit(l, now)) {
            return None;
        }
    }
    let commit = p.read.clone().or(now).unwrap_or_else(|| p.at.clone());
    Some(Holds { commit, at: util::epoch_of(p.decided.as_deref().unwrap_or(&p.at)), verdict: true, handed: false })
}

/// **The member whose verifier is reading** (`wsp-430`, compounding-122): at
/// review, with a pass open on the commit it is at. A pass opens only once the
/// row's mechanical check is clear, so this is "reviewed and green", and the
/// seat has nothing left to do: the verifier reads in the tree, which stays,
/// and a block starts a rework seat from the verdict
/// ([`crate::cycle`]'s `sent_back_unseated`). The time is the member's own
/// review, so a turn begun since is somebody's.
fn handed(tasks: &[Task], member: &Task) -> Option<Holds> {
    use crate::verification::{latest, same_commit, State as Verdict};
    let p = latest(tasks, &member.id)?;
    if p.state != Verdict::Running {
        return None;
    }
    if let (Some(read), Some(now)) = (p.own(), crate::repair::commit_of(member).as_deref()) {
        if !same_commit(read, now) {
            return None;
        }
    }
    let at = last_stamp(member, "review:").unwrap_or_else(|| util::epoch_of(&p.at));
    let commit = format!("{} (pass {})", p.read.clone().unwrap_or_else(|| "no commit".into()), p.at);
    Some(Holds { commit, at, verdict: false, handed: true })
}

/// The member as settled: a verdict that holds, or — with no pass at all, no
/// verifier owed and the trunk holding its commits — the grace since it landed
/// and reviewed. **A pass that is not a holds is never settled**, whatever the
/// list says: a blocks verdict is answered from this agent's context.
fn settled(tasks: &[Task], member: &Task, owed: bool) -> Option<Holds> {
    if let Some(h) = holds(tasks, member) {
        return Some(h);
    }
    if let Some(h) = handed(tasks, member) {
        return Some(h);
    }
    if owed || crate::verification::latest(tasks, &member.id).is_some() {
        return None;
    }
    let commit = crate::repair::landed(member)?;
    let at = ["wsp: landed", "review:"].iter().filter_map(|n| last_stamp(member, n)).max()?;
    (util::epoch_secs() - at >= SETTLE_GRACE_SECS).then_some(Holds { commit, at, verdict: false, handed: false })
}

/// When the newest `## Log` line containing `needle` was written.
fn last_stamp(t: &Task, needle: &str) -> Option<i64> {
    let log = t.section("Log")?;
    let line = log.lines().filter(|l| l.contains(needle)).last()?;
    let stamp = line.trim_start_matches("- ").split_whitespace().next()?;
    stamp.contains('T').then(|| util::epoch_of(stamp))
}

/// Why an agent is left running.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Left {
    /// Nobody can read the seat this pass.
    Unreadable,
    /// A turn in flight, or an agent still coming up.
    Turn(State),
    /// On a prompt, or behind its own open `wsp ask`.
    Waiting(crate::waiting::Wait),
    /// A turn began after the verdict.
    Typed,
    /// The backend cannot say whether a turn began after the verdict.
    Untold,
    /// The seat holds a governor post.
    Governor(String),
    /// Nothing names a process to confirm the ending by.
    NoPid,
}

impl Left {
    /// Whether this passes by itself, and is checked again silently next tick.
    fn passes(&self) -> bool {
        matches!(self, Left::Unreadable | Left::Turn(_) | Left::Waiting(_))
    }

    fn sentence(&self) -> String {
        match self {
            Left::Unreadable => "nobody can read its seat".into(),
            Left::Turn(s) => format!("its seat reads {}", s.as_str()),
            Left::Waiting(w) => w.sentence(),
            Left::Typed => "a turn began at its seat after the verdict, so somebody is using it and it is theirs to end".into(),
            Left::Untold => "its seat cannot say whether anybody has typed to it since the verdict".into(),
            Left::Governor(scope) => format!("its seat governs {scope}"),
            Left::NoPid => "nothing names its process, so an ending could not be confirmed".into(),
        }
    }
}

/// What the seat is asked, gathered so [`left`] can be decided without one.
pub struct Reading {
    pub state: Option<State>,
    pub wait: Option<crate::waiting::Wait>,
    pub governs: Option<String>,
    pub typed: Option<bool>,
    pub pids: Option<Vec<u32>>,
}

/// **The decision.** `None` is end it; `Some` is why not.
///
/// The governor first, because it is never ended whatever else is true. A seat
/// that reads `Gone` or `Empty` has no agent left in it to be using: there is
/// nobody to have typed and nothing to confirm, and ending it is releasing the
/// claim and closing the pane.
pub fn left(r: &Reading) -> Option<Left> {
    if let Some(scope) = &r.governs {
        return Some(Left::Governor(scope.clone()));
    }
    let Some(state) = r.state else { return Some(Left::Unreadable) };
    if let Some(w) = &r.wait {
        return Some(Left::Waiting(w.clone()));
    }
    match state {
        State::Gone | State::Empty => return None,
        State::Idle => {}
        other => return Some(Left::Turn(other)),
    }
    match r.typed {
        Some(true) => return Some(Left::Typed),
        None => return Some(Left::Untold),
        Some(false) => {}
    }
    match &r.pids {
        Some(p) if !p.is_empty() => None,
        _ => Some(Left::NoPid),
    }
}

/// One pass over every member at `review` that holds a seat, and then over the
/// first seats of rows run as legs.
///
/// **Every member, whatever its list is doing** (`wsp-336`): `wsp-193` read only
/// the members of a list still running, held or parked, and the seventeen idle
/// panes of 2026-11-02 were nobody's. Whether a verifier is still owed is read
/// off the **open** lists alone — their groups that wsp runs — and the verdict
/// off the member.
pub fn tick(store: &Store, seats: &dyn Seats) {
    // The rows whose seat ended on this tick, or was found gone: their trees
    // are swept below whatever their status (`wsp-691`).
    let mut ended = exits(store, seats);
    // A seat its exit is still to end (a turn in flight, or left running by it)
    // is that ending's alone: the `--end-seat` helper may be ending it now.
    let owned = exit_owns(store);
    let lists = open_lists(store);
    let mut tasks = None;
    let mut asks = None;
    let mut seated = std::collections::BTreeSet::new();
    for id in seated_rows(store) {
        seated.insert(id.clone());
        if seat_of(store, &id).is_some_and(|seat| seats.absent(&seat)) {
            ended.insert(id.clone());
        }
        let Some(m) = store.find_task(&id) else { continue };
        let Some(h) = due(store, &lists, &mut tasks, &m) else { continue };
        let Some(seat) = seat_of(store, &id) else {
            // Settled, and bound to no seat: nothing here can be asked or confirmed,
            // and `repair`'s gone-member pass is the one that says so.
            continue;
        };
        if owned.contains(&seat) {
            continue;
        }
        let w = list_of_member(&lists, &m.id);
        let asks = asks.get_or_insert_with(|| crate::waiting::Asks::read(store));
        if end_one(store, seats, w, &m.id, &seat, &h, asks) {
            record_ended(store, &m.id, &h);
            ended.insert(m.id.clone());
        }
    }
    ended.extend(released_seats(store, seats, &lists, &seated, &mut tasks, &mut asks));
    original_seats(store, seats);
    // `wsp-453`: what a finished row's tree still has running goes with its
    // seat, or by the next tick where the seat went some other way. Not in a
    // test, which would signal the machine's own processes, unless the test
    // asked for it ([`tests::SCANS`]) over a tree of its own.
    if scans_finished() {
        stop_finished(store, seats, &ended);
    }
}

/// Whether the tick scans finished trees: always, but in a test only where it
/// asked to on its thread.
fn scans_finished() -> bool {
    #[cfg(any(test, feature = "test-support"))]
    if crate::base::under_test() {
        return tests::SCANS.with(std::cell::Cell::get);
    }
    true
}

/// [`crate::check_tree::left_in_finished`], asked of a fleet's seats, with
/// each row's own seat read off its binding or claim ([`seat_of`]).
fn left_in_finished_by(store: &Store, seats: &dyn Seats, ended: &std::collections::BTreeSet<String>) -> Option<Vec<crate::check_tree::Left>> {
    // One `ps` for the whole scan, not one per seat (`wsp-480`); each scan takes
    // its own, so the look after a signal is a fresh one.
    crate::place_super::one_ps(|| {
        crate::check_tree::left_in_finished(
            store,
            seats.census()?,
            &|seat| seats.pids(seat),
            &crate::legs::staged,
            &|row| seat_of(store, row),
            &|row| verifier_seats(store, row),
            ended,
        )
    })
}

/// The seats spawned with `--verify` on `row` that still stand: each standing
/// pass's pane (`wsp-453`). What they run in the row's tree is the
/// verifier's, never a leftover of the member's.
fn verifier_seats(store: &Store, row: &str) -> Vec<String> {
    let Some(t) = store.find_task(row) else { return Vec::new() };
    crate::verification::passes(&t).into_iter().filter(|p| p.standing()).filter_map(|p| p.pane).collect()
}

/// How long [`stop_finished`] gives a `TERM` before it looks again and sends
/// `KILL`. Short in a test, whose one process exits on `TERM` at once.
const TERM_GRACE_MS: u64 = if cfg!(test) { 100 } else { 1500 };

/// Stop what the finished rows left running (`wsp-453`): `TERM`, a moment,
/// then `KILL` for what is still there, and a `cycle.log` line for each tree,
/// naming each pid with its command, and the same as a note on the row.
/// Run by the tick, so a row that reaches review has nothing of its own
/// running by the next one; a row at review whose seat is open, and a row in
/// `ended` (its seat ended on this tick), are swept too (`wsp-691`,
/// [`crate::check_tree::left_in_finished`]). Returns the lines said.
pub fn stop_finished(store: &Store, seats: &dyn Seats, ended: &std::collections::BTreeSet<String>) -> Vec<String> {
    let Some(found) = left_in_finished_by(store, seats, ended) else { return Vec::new() };
    let mut said = say_spared(store, &found);
    let found: Vec<_> = found.into_iter().filter(|l| !l.pids.is_empty()).collect();
    if found.is_empty() {
        return said;
    }
    let all = |l: &[crate::check_tree::Left]| l.iter().flat_map(|t| t.pids.clone()).collect::<Vec<u32>>();
    let named = crate::check_tree::commands(&all(&found));
    for t in &found {
        crate::check::note_tree_stop(store, &t.row, &t.pids);
    }
    crate::check_tree::signal("TERM", &all(&found));
    std::thread::sleep(std::time::Duration::from_millis(TERM_GRACE_MS));
    let still = left_in_finished_by(store, seats, ended).unwrap_or_default();
    // Only what was sent `TERM`: a pid that came since is the next tick's.
    let still: Vec<u32> = all(&still).into_iter().filter(|p| all(&found).contains(p)).collect();
    crate::check_tree::signal("KILL", &still);
    for t in &found {
        let kill: Vec<u32> = t.pids.iter().copied().filter(|p| still.contains(p)).collect();
        let line = stopped_line(&format!("stopped in finished row {} tree", t.row), t, &kill, &named);
        crate::store::log_line(store, &line);
        note_on(store, &t.row, &line);
        said.push(line);
    }
    said
}

/// The line a stop says: `head` and the tree, then `TERM` and the pids, each
/// with its command, then `KILL` and the pids that needed it.
fn stopped_line(head: &str, t: &crate::check_tree::Left, kill: &[u32], named: &[(u32, String)]) -> String {
    let path = util::contract(std::path::Path::new(&t.tree));
    let list = |p: &[u32]| p.iter().map(u32::to_string).collect::<Vec<_>>().join(" ");
    let what = |p: &u32| {
        let cmd = named.iter().find(|(q, _)| q == p).map(|(_, c)| c.as_str()).unwrap_or("(gone)");
        format!("{p} `{}`", util::truncate(cmd, 120))
    };
    let mut line = format!("{head} {path}: TERM {}", list(&t.pids));
    line.push_str(&format!(" ({})", t.pids.iter().map(what).collect::<Vec<_>>().join(", ")));
    if !kill.is_empty() {
        line.push_str(&format!(", KILL {}", list(kill)));
    }
    line
}

/// `line` as a note on row `id`, where there is such a row.
fn note_on(store: &Store, id: &str, line: &str) {
    if let Some(mut t) = store.find_task(id) {
        let _ = crate::log::note(store, &mut t, &format!("wsp: {line}"));
    }
}

/// Stop what row `row` has left standing in its tree (`wsp-691`): at its
/// submit (`wsp review`, `wsp submit`, `wsp leg done`: `submit` set, which
/// spares the caller's own seat's agent and its foreground chain and nothing
/// else of it) or as its seat is despawned (every live seat kept whole). By
/// working directory in the row's tree and by nothing else; `TERM`, a moment,
/// `KILL`, each pid and its command said in `cycle.log` and on the row. `why`
/// heads the line. Not in a test unless it asked ([`tests::SCANS`]).
pub fn stop_in_tree(store: &Store, row: &str, submit: bool, why: &str) -> Vec<String> {
    if !scans_finished() {
        return Vec::new();
    }
    let Some(tree) = crate::cmd_checkout::member_tree(store, row) else { return Vec::new() };
    stop_tree(store, why, &|| crate::check_tree::left_in_tree(row, &tree, submit))
}

/// [`stop_in_tree`] over what `look` finds, asked again after the `TERM`.
pub(crate) fn stop_tree(store: &Store, why: &str, look: &dyn Fn() -> Option<crate::check_tree::Left>) -> Vec<String> {
    let Some(found) = look() else { return Vec::new() };
    let mut said = say_spared(store, std::slice::from_ref(&found));
    if found.pids.is_empty() {
        return said;
    }
    let named = crate::check_tree::commands(&found.pids);
    crate::check::note_tree_stop(store, &found.row, &found.pids);
    crate::check_tree::signal("TERM", &found.pids);
    std::thread::sleep(std::time::Duration::from_millis(TERM_GRACE_MS));
    let still: Vec<u32> = look().map(|l| l.pids).unwrap_or_default().into_iter().filter(|p| found.pids.contains(p)).collect();
    crate::check_tree::signal("KILL", &still);
    let line = stopped_line(&format!("{why}: stopped what row {} left in its tree", found.row), &found, &still, &named);
    crate::store::log_line(store, &line);
    note_on(store, &found.row, &line);
    said.push(line);
    said
}

/// What the sweep let be, said in `cycle.log` once per pid for as long as this
/// process lives (`wsp-478`). Returns the lines said.
fn say_spared(store: &Store, found: &[crate::check_tree::Left]) -> Vec<String> {
    static SAID: std::sync::Mutex<std::collections::BTreeSet<String>> = std::sync::Mutex::new(std::collections::BTreeSet::new());
    let mut said = Vec::new();
    let mut seen = SAID.lock().unwrap_or_else(|e| e.into_inner());
    for l in found {
        for (pid, why) in &l.spared {
            if seen.insert(crate::check_tree::spared_key(l, *pid, why)) {
                let line = crate::check_tree::spared_line(l, *pid, why);
                crate::store::log_line(store, &line);
                said.push(line);
            }
        }
    }
    said
}

fn open_lists(store: &Store) -> Vec<Worklist> {
    store
        .worklists()
        .into_iter()
        .filter(|w| matches!(w.status(), WorklistStatus::Running | WorklistStatus::Held | WorklistStatus::Parked))
        .collect()
}

fn list_of_member<'a>(lists: &'a [Worklist], member: &str) -> Option<&'a Worklist> {
    lists.iter().find(|w| w.groups().iter().any(|g| g.members.contains(&member.to_string())))
}

/// The member's settlement when it is one to end an agent for, and not already
/// ended or failed: at `review`, no verifier or barrier row, not a staged row.
fn due(store: &Store, lists: &[Worklist], tasks: &mut Option<Vec<Task>>, m: &Task) -> Option<Holds> {
    if m.status() != Status::Review || m.tags.iter().any(|g| g == crate::cycle::VERIFY_TAG || g == crate::cycle::BARRIER_TAG) {
        return None;
    }
    // A row run as legs or pieces: its first seat is [`original_seats`]', and
    // its parts' seats are ended by the tick, each from its entry.
    if crate::inner::run_inside(m) {
        return None;
    }
    let owed = list_of_member(lists, &m.id)
        .is_some_and(|w| w.groups().iter().any(|g| g.members.contains(&m.id) && g.policy_for(&m.id).is_some()));
    let tasks = tasks.get_or_insert_with(|| store.tasks());
    let h = settled(tasks, m, owed)?;
    // A seat that may have started servers of its own keeps its pane until the
    // project's `at_stop:` has run, which is when its tree goes.
    if h.handed && crate::at_stop::declared(store, m) {
        return None;
    }
    (!ended(m, &h) && !failed(m, &h.commit)).then_some(h)
}

/// **The members whose seat nobody holds a record of.** A pane released at
/// review has neither claim nor binding, so [`seated_rows`] cannot see it and
/// it stood open, idle, for as long as the row waited for `wsp done` — five
/// panes and 1.9 GB on 2026-11-02, `wsp-340`.
///
/// Found from the other side: each pane the backends hold whose label opens
/// with a task's id, kept only where that task's last claim was made from this
/// very pane and let go of. A pane another row has claimed or is bound to is
/// that row's. Ended by [`end_one`], with all its rules.
fn released_seats(
    store: &Store,
    seats: &dyn Seats,
    lists: &[Worklist],
    seated: &std::collections::BTreeSet<String>,
    tasks: &mut Option<Vec<Task>>,
    asks: &mut Option<crate::waiting::Asks>,
) -> Vec<String> {
    let mut ended = Vec::new();
    let Some(census) = seats.census() else { return ended };
    let held = store.held_seats();
    // Read once for the census; a pane's label is an id wsp wrote, so it is found
    // by `task_now`, which guesses nothing, and not by `find_task`, whose miss
    // for a pane that is no row's reads every task (wsp-741).
    let renamed = store.renamed_ids();
    for (seat, label) in census {
        let id = label.split(" · ").next().unwrap_or_default().trim_start_matches('(').to_string();
        if held.contains(&seat) || seated.contains(&id) {
            continue;
        }
        let Some(m) = store.task_now(&renamed, &id) else { continue };
        if !released_from(&m, &seat) {
            continue;
        }
        let Some(h) = due(store, lists, tasks, &m) else { continue };
        let w = list_of_member(lists, &m.id);
        let asks = asks.get_or_insert_with(|| crate::waiting::Asks::read(store));
        if end_one(store, seats, w, &m.id, &seat, &h, asks) {
            record_ended(store, &m.id, &h);
            ended.push(m.id.clone());
        }
    }
    ended
}

/// Whether the member's last claim was made from `seat` and has been let go.
fn released_from(m: &Task, seat: &str) -> bool {
    crate::attempt::attempts_of(m)
        .iter()
        .rfind(|a| a.leg.is_none())
        .is_some_and(|a| a.pane == seat && !a.until.is_empty())
}

/// Every row a seat is held for: by a claim or by a binding that is not a leg's,
/// each once.
fn seated_rows(store: &Store) -> Vec<String> {
    let mut ids: std::collections::BTreeSet<String> = store.claims().into_keys().collect();
    ids.extend(
        store
            .bindings()
            .values()
            .filter(|b| b.get("leg").is_none())
            .filter_map(|b| b.get("task_id").and_then(|t| t.as_str()).map(str::to_string)),
    );
    ids.into_iter().collect()
}

/// The member's seat: its binding, or — where a reaped binding left only the
/// claim — the seat of the agent the claim names.
pub fn seat_of(store: &Store, member: &str) -> Option<String> {
    let bindings = store.bindings();
    let bound = bindings
        .iter()
        .find(|(_, b)| b.get("task_id").and_then(|t| t.as_str()) == Some(member) && b.get("leg").is_none())
        .map(|(pane, _)| pane.clone());
    bound.or_else(|| {
        let agent = store.claims().get(member)?.get("agent_id")?.as_str()?.to_string();
        let seat = store.agents_held().get(&agent)?.get("seat")?.as_str()?.to_string();
        (!seat.is_empty()).then_some(seat)
    })
}

/// Whether this settlement's ending is already recorded on the member.
fn ended(m: &Task, h: &Holds) -> bool {
    let line = h.ended_line();
    m.section("Log").is_some_and(|l| l.lines().any(|x| x.ends_with(&line)))
}

/// Whether ending the member for this verdict has already been tried and
/// failed — the record that makes a failure told once and not retried.
fn failed(m: &Task, commit: &str) -> bool {
    let (who, at) = (format!("{NOT_ENDED} {} (", m.id), format!(" at {commit} — "));
    m.section("Log").is_some_and(|l| l.lines().any(|x| x.contains(&who) && x.contains(&at)))
}

/// What a seat's ending reads of whoever typed to it since `at`, for a
/// member's seat and a staged row's first one alike.
///
/// **A verified seat is never left without an end** (`wsp-333`, `wsp-799`):
/// where `bounded`, a backend that cannot say whether anybody typed to it does
/// not hold it, and one a turn began at is kept [`VERDICT_KEPT_SECS`] past `at`
/// — the line says until when — and then ended, by the guards that still stand:
/// never mid-turn, never behind a prompt or its own ask, never a governor seat.
struct Typing {
    bounded: bool,
    /// [`Reading::typed`].
    typed: Option<bool>,
    until: i64,
    /// `until` has gone by.
    due: bool,
    /// Asked, and the backend could not say.
    unknown: bool,
}

impl Typing {
    fn read(store: &Store, seats: &dyn Seats, seat: &str, at: i64, bounded: bool) -> Typing {
        let until = at + VERDICT_KEPT_SECS;
        let due = bounded && util::epoch_secs() >= until;
        let began = if due { None } else { seats.turn_began_since(store, seat, at) };
        // wsp's own queued note or answer is nobody typing (`wsp-1204`).
        let began = began.map(|b| b && !crate::sent::only_wsps_turns(store, seat, at));
        let typed = if bounded { began.or(Some(false)) } else { began };
        Typing { bounded, typed, until, due, unknown: !due && began.is_none() }
    }

    /// What an ending's line adds about it.
    fn said(&self) -> String {
        if self.due {
            format!(", a seat kept until {} at the latest for whoever was using it and ended then", util::iso_at(self.until))
        } else if self.bounded && self.unknown {
            ", where nobody could say whether a turn began".to_string()
        } else {
            String::new()
        }
    }
}

/// End the member's agent if nothing says leave it. `true` when it was ended
/// and confirmed gone.
fn end_one(store: &Store, seats: &dyn Seats, w: Option<&Worklist>, member: &str, seat: &str, h: &Holds, asks: &crate::waiting::Asks) -> bool {
    let state = seats.state(seat);
    // **A shell of its own does not hold a seat whose row is verified or
    // settled** (`wsp-428`). Its work is in and landed, so the dev server or
    // watch it left running has nothing to wake the agent for: it stood 55
    // minutes after its verdict and held its group's barrier. Ending is the
    // group signalled, and that kills the shell, which is the point. A question
    // it asked, a prompt, a turn and a person typing still hold it below.
    let shells = Default::default();
    // A retro run's seat has an end with no verdict too.
    let bounded = h.verdict || store.find_task(member).is_some_and(|t| retro_of(store, &t).is_some());
    let typing = Typing::read(store, seats, seat, h.at, bounded);
    let reading = Reading {
        state,
        wait: crate::waiting::reading(state, asks, &shells, seat, member),
        governs: crate::place::governs(&store.governors(), &crate::place::Seat::new(seat)),
        typed: typing.typed,
        pids: seats.pids(seat),
    };
    let by = w.map_or(member, |w| w.id.as_str());
    match left(&reading) {
        Some(Left::Typed) if bounded => {
            say_kept(store, w, member, seat, h, typing.until);
            return false;
        }
        Some(why) => {
            if !why.passes() {
                say_left(store, w, member, seat, &why, h);
            }
            return false;
        }
        None => {}
    }
    let pids = reading.pids.unwrap_or_default();
    let claimed = store.claims().contains_key(member);
    // A seat handed to its verifier leaves its tree to it, and a tree with
    // commits the trunk has not got is kept (`wsp-344`): `despawn` alone keeps
    // only uncommitted work.
    let keep = h.handed || crate::worklist::holds_unlanded(store, member);
    let ending = match claimed {
        true => crate::cycle::despawned_keeping(store, member, keep),
        false => crate::cycle::despawn_seat_keeping(seat, keep),
    };
    match ending.and_then(|()| confirm_gone(seats, &pids)) {
        Ok(()) => {
            let kept = typing.said();
            let tree = if keep && !h.handed { ", its tree kept: it holds commits the trunk has not got" } else { "" };
            crate::store::log_line(store, &format!("{by} {member} ({seat}) ended — {}{kept}{tree}, and no pid of it is running", h.because()));
            true
        }
        Err(why) => {
            not_ended(store, w, member, seat, h, &why);
            false
        }
    }
}

/// The first seat of every row run as legs or pieces, ended once the row has no
/// part left to run and has landed.
///
/// **Its own record, because the seat has no other.** `wsp release <row>` drops
/// the binding and the claim, so the pane stays open with nothing naming it but
/// the line [`handed_to_legs`] wrote. Ended by the member's own rules — never in
/// a turn, behind a prompt or an ask, typed to since it handed the row over, or
/// holding a governor post — and confirmed by pid, once, a failure not retried.
/// Where the row's verifier holds, the typing is read since the verdict and has
/// an end ([`Typing`], `wsp-1205`).
fn original_seats(store: &Store, seats: &dyn Seats) {
    let mut asks = None;
    let bindings = store.bindings();
    let tasks = store.tasks_shared();
    for row in tasks.iter().filter(|t| crate::inner::run_inside(t)) {
        if !matches!(row.status(), Status::Review | Status::Done) || crate::repair::landed(row).is_none() {
            continue;
        }
        let legs = crate::legs::legs(row);
        if legs.iter().any(|l| !matches!(l.state, crate::legs::State::Done | crate::legs::State::Skipped)) {
            continue;
        }
        if !crate::pieces::record(row).pieces.iter().all(crate::pieces::settled) {
            continue;
        }
        let verdict = holds(&tasks, row);
        for (seat, at) in handed_seats(row) {
            if original_recorded(row, &seat) || bindings.contains_key(&seat) {
                continue;
            }
            let state = seats.state(&seat);
            // As for a member: its work has landed, a shell of its own holds nothing (`wsp-428`).
            let shells = Default::default();
            let asks = asks.get_or_insert_with(|| crate::waiting::Asks::read(store));
            let since = verdict.as_ref().map_or(at, |h| h.at);
            let typing = Typing::read(store, seats, &seat, since, verdict.is_some());
            let reading = Reading {
                state,
                wait: crate::waiting::reading(state, asks, &shells, &seat, &row.id),
                governs: crate::place::governs(&store.governors(), &crate::place::Seat::new(seat.as_str())),
                typed: typing.typed,
                pids: seats.pids(&seat),
            };
            if let Some(why) = left(&reading) {
                match &verdict {
                    Some(h) if why == Left::Typed => {
                        let lists = open_lists(store);
                        say_kept(store, list_of_member(&lists, &row.id), &row.id, &seat, h, typing.until);
                    }
                    _ if !why.passes() => {
                        let line = format!("wsp: original seat {seat} is left running: {}", why.sentence());
                        if once(store, &row.id, &line) {
                            crate::store::log_line(store, &format!("{}: {}", row.id, line.trim_start_matches("wsp: ")));
                        }
                    }
                    _ => {}
                }
                continue;
            }
            let pids = reading.pids.unwrap_or_default();
            let outcome = crate::cycle::despawn_seat(&seat).and_then(|()| confirm_gone(seats, &pids));
            let line = match &outcome {
                Ok(()) => format!("{ORIGINAL_ENDED} {seat} {ORIGINAL_ENDED_TAIL}{}", typing.said()),
                Err(why) => format!("{ORIGINAL_NOT_ENDED} {seat} — {}", util::truncate(&why_not_ended(why), 200)),
            };
            if once(store, &row.id, &line) {
                crate::store::log_line(store, &format!("{}: {}", row.id, line.trim_start_matches("wsp: ")));
            }
        }
    }
}

/// Whether an ending of that original seat, successful or failed, is on the row.
fn original_recorded(row: &Task, seat: &str) -> bool {
    let (ended, failed) = (format!("{ORIGINAL_ENDED} {seat} "), format!("{ORIGINAL_NOT_ENDED} {seat} "));
    row.section("Log").is_some_and(|l| l.lines().any(|x| x.contains(&ended) || x.contains(&failed)))
}

/// The seats that handed this row to its legs, each with when.
fn handed_seats(row: &Task) -> Vec<(String, i64)> {
    let Some(log) = row.section("Log") else { return Vec::new() };
    log.lines()
        .filter_map(|l| {
            let rest = l.trim_start_matches("- ");
            let (stamp, said) = rest.split_once(' ')?;
            let seat = said.strip_prefix(HANDED)?.trim().strip_suffix(HANDED_TAIL)?.trim();
            (!seat.is_empty()).then(|| (seat.to_string(), util::epoch_of(stamp)))
        })
        .collect()
}

/// Written by `wsp release` before it drops the binding of a seat that stages a
/// row: the one record that names the seat afterwards.
pub fn handed_to_legs(store: &Store, row: &str, seat: &str, binding: &serde_json::Value) {
    if binding.get("leg").is_some() {
        return;
    }
    let Some(t) = store.find_task(row) else { return };
    if t.status() != Status::Doing || !crate::inner::run_inside(&t) {
        return;
    }
    once(store, row, &format!("{HANDED} {seat} {HANDED_TAIL}"));
}

/// `Ok` once none of `pids` is running. Given [`GONE_WITHIN_MS`] after the
/// despawn to go by themselves; those still running then are sent `SIGTERM`,
/// and after [`TERM_WITHIN_MS`] more `SIGKILL`, and the failure is said only
/// if one survives that too (`compound-053`: a member's seat released and
/// claimed afresh was despawned, its pids outlived it, and nothing ended them).
/// The member's check, and the verifier's in [`crate::cycle::end_passes`].
pub fn confirm_gone(seats: &dyn Seats, pids: &[u32]) -> Result<(), String> {
    let test = crate::base::under_test();
    let start = std::time::Instant::now();
    let ms = |m: u64| std::time::Duration::from_millis(if test { 0 } else { m });
    // The signals, each sent once, at the deadline that ends its wait.
    let stages = [(ms(GONE_WITHIN_MS), Some(false)), (ms(GONE_WITHIN_MS + TERM_WITHIN_MS), Some(true)), (ms(GONE_WITHIN_MS + TERM_WITHIN_MS + KILL_WITHIN_MS), None)];
    let mut running: Vec<u32> = Vec::new();
    for (until, then) in stages {
        loop {
            running = seats.running(pids);
            if running.is_empty() {
                return Ok(());
            }
            if start.elapsed() >= until {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
        match then {
            Some(hard) => seats.signal(&running, hard),
            None => break,
        }
    }
    let list = running.iter().map(|p| p.to_string()).collect::<Vec<_>>().join(" ");
    Err(format!("despawned, and pid {list} is still running after TERM and KILL"))
}

/// A verifier's seat, read before [`crate::cycle::end_passes`] closes it: the
/// pids its ending is confirmed by, or why it is left.
///
/// **The member's rule, less what does not apply to a verifier.** A seat that
/// reads `Gone` or `Empty` has nothing in it to confirm; one nobody can read is
/// left silently and asked again next tick; one with no pid is [`Left::NoPid`],
/// left and said, because closing a pane that nothing confirms is how the
/// `ppid=1` survivor became invisible. No turn, prompt or typed check: a
/// verifier is ended on its own verdict, or because a later landing made its
/// reading worthless, and both stand whatever its screen shows.
pub fn verifier_pids(seats: &dyn Seats, seat: &str) -> Result<Vec<u32>, Left> {
    if let Some(pids) = seats.pids(seat).filter(|p| !p.is_empty()) {
        return Ok(pids);
    }
    match seats.state(seat) {
        Some(State::Gone | State::Empty) => Ok(Vec::new()),
        None => Err(Left::Unreadable),
        Some(_) => Err(Left::NoPid),
    }
}

/// A verifier left running for a reason that will not pass: said once per
/// pass, on the member's row, in `cycle.log`, and to the run's governor.
pub fn say_verifier_left(store: &Store, w: Option<&Worklist>, member: &str, seat: &str, opened: &str, why: &Left) {
    if why.passes() {
        return;
    }
    let line = format!("{VERIFIER_LEFT} {member} ({seat}, opened {opened}): {}", why.sentence());
    if !once(store, member, &line) {
        return;
    }
    let by = w.map_or(member, |w| w.id.as_str());
    crate::store::log_line(store, &format!("{by} {member}: {}", line.trim_start_matches("wsp: ")));
    if let Some(w) = w {
        crate::cycle::tell(store, w, &format!(
            "The verifier of {member} in {seat} is left running: {}. \
             `wsp despawn --pane {seat}` is the hand version.",
            why.sentence()
        ));
    }
}

/// A finished leg's seat left running for a reason that will not pass: said once on
/// the row and in `cycle.log`, as [`say_verifier_left`] says a verifier's.
pub fn say_leg_left(store: &Store, row: &str, leg: &str, seat: &str, why: &Left) {
    say_part_left(store, row, &format!("leg {leg}"), seat, why)
}

/// [`say_leg_left`] for any part of a row run inside: `leg build`, `piece 2`.
pub fn say_part_left(store: &Store, row: &str, part: &str, seat: &str, why: &Left) {
    if why.passes() {
        return;
    }
    let line = format!("wsp: {part}'s seat {seat} is left running: {}", why.sentence());
    if once(store, row, &line) {
        crate::store::log_line(store, &format!("{row}: {}", line.trim_start_matches("wsp: ")));
    }
}

/// The ending, on the member's row, once — re-read under the lock so two
/// passes racing write it once.
fn record_ended(store: &Store, id: &str, h: &Holds) {
    let line = h.ended_line();
    let wrote = store.locked(|| {
        let Some(mut t) = store.find_task(id) else { return false };
        if ended(&t, h) {
            return false;
        }
        t.log(&line);
        t.touch();
        store.save_task(&t).is_ok()
    });
    // Committed with the write, as every store write is (`wsp-433`): this runs
    // from the daemon's tick, whose caller commits none of it.
    if wrote {
        store.git_commit(&format!("wsp: {id}'s seat ended"));
    }
}

/// Why an ending failed, with what was not empty where the error is only
/// "Directory not empty" (`wsp-067`), which names nothing.
///
/// **Not always the tree** (`wsp-085`). A despawn that answers "is still
/// standing, so nothing was released" failed before any tree was touched: it
/// is the backend's end, removing the seat's own directory while the agent's
/// last hooks still wrote into it (`wsp-092` moves such a directory aside
/// now). This said "the tree is in use" for cpd-413 and cpd-1000 on m1-fixes-3,
/// and sent the reader to the member's tree for a cause that was never there.
pub fn why_not_ended(why: &str) -> String {
    if !(why.contains("Directory not empty") || why.contains("os error 66") || why.contains("os error 39")) {
        return why.to_string();
    }
    if why.contains("still standing, so nothing was released") {
        format!("{why} — the seat's own directory was written as it was removed (its agent's last hooks), so the seat was not ended; its tree was not touched")
    } else {
        format!("{why} — the tree is in use: a process still writes in it, so it could not be removed")
    }
}

/// A failed ending: on the row, in `cycle.log`, and to the governor — once,
/// because the row's line is what the next pass reads as "already tried".
fn not_ended(store: &Store, w: Option<&Worklist>, member: &str, seat: &str, h: &Holds, why: &str) {
    let why = &why_not_ended(why);
    let commit = &h.commit;
    let line = format!("{NOT_ENDED} {member} ({seat}) at {commit} — {}", util::truncate(why, 200));
    if !once(store, member, &line) {
        return;
    }
    crate::store::log_line(store, &format!("{} {member}: {}", w.map_or(member, |w| w.id.as_str()), line.trim_start_matches("wsp: ")));
    if let Some(w) = w {
        crate::cycle::tell(store, w, &format!(
            "{member}: {}, and ending its agent ({seat}) failed: {}. \
             It will not be tried again for this verdict; `wsp despawn {member}` is the hand version.",
            h.because(),
            util::truncate(why, 160)
        ));
    }
}

/// An agent left running for a reason that will not pass: said once per
/// reason per verdict.
fn say_left(store: &Store, w: Option<&Worklist>, member: &str, seat: &str, why: &Left, h: &Holds) {
    let line = format!("{} {member} ({seat}) at {}: {}", h.left_line(), h.commit, why.sentence());
    if !once(store, member, &line) {
        return;
    }
    crate::store::log_line(store, &format!("{} {member}: {}", w.map_or(member, |w| w.id.as_str()), line.trim_start_matches("wsp: ")));
    if let Some(w) = w {
        crate::cycle::tell_news(store, w, &format!(
            "{member}: {}, and its agent ({seat}) is left running: {}.",
            h.because(),
            why.sentence()
        ));
    }
}

/// A seat a turn began at since its verdict, kept for whoever is
/// using it until `until` and ended then: said once per verdict, on the row, in
/// `cycle.log` and to the run's governor, with the time.
fn say_kept(store: &Store, w: Option<&Worklist>, member: &str, seat: &str, h: &Holds, until: i64) {
    let line = format!(
        "{} {member} ({seat}) at {}: a turn began at its seat after the verdict, so it is kept for whoever is using it until {}, and ended then",
        h.kept_line(),
        h.commit,
        util::iso_at(until)
    );
    if !once(store, member, &line) {
        return;
    }
    crate::store::log_line(store, &format!("{} {member}: {}", w.map_or(member, |w| w.id.as_str()), line.trim_start_matches("wsp: ")));
    if let Some(w) = w {
        crate::cycle::tell_news(store, w, &format!(
            "{member}: {}, and its agent ({seat}) is kept until {}: a turn began at it after the verdict.",
            h.because(),
            util::iso_at(until)
        ));
    }
}

/// Write `line` on the row unless it is already there; whether it was written.
fn once(store: &Store, id: &str, line: &str) -> bool {
    store.locked(|| {
        let Some(mut t) = store.find_task(id) else { return false };
        if t.section("Log").is_some_and(|l| l.lines().any(|x| x.ends_with(line))) {
            return false;
        }
        t.log(line);
        t.touch();
        store.save_task(&t).is_ok()
    })
}

// ---- an accepted exit ends its seat (`wsp-615`, row E4) ----------------------

/// Where the seats of accepted exits wait for their ending: seat → the row, the
/// kind and when it was accepted, and `left` once it was left running. Read by
/// the cap ([`exited_seats`]), by the older endings that step aside for it
/// ([`exit_owns`]), and ended by [`end_exit`].
const EXITS: &str = "exits.json";

/// The line on the row saying the seat of its accepted exit was ended.
pub const EXIT_ENDED: &str = "ended: its exit was accepted at";

/// The line on the row saying that seat is left running, and why.
const EXIT_LEFT: &str = "wsp: the exit is accepted and its seat is left running —";

/// How long after its exit was accepted a check's seat a turn began at is
/// kept for whoever is using it, before it is ended all the same
/// (`compound-react-044`). A check's seat is the run's: nothing is owed at it
/// after its verdict, and cpd-102 stood 44 min past its own because "left
/// running" had no end. Under the tick (20 s), so the seat is gone within
/// 120 s of its verdict.
pub const CHECK_KEPT_SECS: i64 = 90;

/// The line on the row saying ending that seat was tried and failed.
const EXIT_NOT_ENDED: &str = "wsp: could not end the seat of an accepted exit";

/// The line on the row saying the seat had gone before its exit's ending came.
const EXIT_GONE: &str = "wsp: the seat of an accepted exit had already gone —";

fn read_exits(store: &Store) -> serde_json::Map<String, serde_json::Value> {
    std::fs::read_to_string(store.state_file(EXITS))
        .ok()
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default()
}

fn write_exits(store: &Store, all: &serde_json::Map<String, serde_json::Value>) -> bool {
    let file = store.state_file(EXITS);
    let tmp = file.with_extension(format!("json.{}", std::process::id()));
    std::fs::write(&tmp, serde_json::Value::Object(all.clone()).to_string()).is_ok() && std::fs::rename(&tmp, &file).is_ok()
}

/// `wsp submit` accepted an exit from `seat` for `row`: the seat is closing.
/// From here it holds no place under the cap ([`exited_seats`]), the older
/// endings leave it alone ([`exit_owns`]), and the tick — or the seat's own
/// `Stop`, where a turn is in flight — ends it.
pub fn exited(store: &Store, seat: &str, row: &str, kind: &str) -> bool {
    store.locked(|| {
        let mut all = read_exits(store);
        all.insert(seat.to_string(), serde_json::json!({ "row": row, "kind": kind, "at": util::epoch_secs() }));
        write_exits(store, &all)
    })
}

/// The seats of accepted exits not yet ended or left: none of them is counted
/// under the cap, seen working or not, as a settled verifier is not (`wsp-385`).
pub fn exited_seats(store: &Store) -> std::collections::BTreeSet<String> {
    read_exits(store).into_iter().filter(|(_, e)| e["left"].as_bool() != Some(true)).map(|(s, _)| s).collect()
}

/// The seats whose ending is their exit's — closing, or left running by it.
/// **One ending per seat**: [`crate::cycle::passes_finished`],
/// [`crate::cycle::checks_finished`] and a `go`'s `--end-check-seat` helper
/// skip these, so a verifier's and a check's seat are not ended twice — the
/// exit's ending writes what theirs would (the pass's end and spend, the
/// barrier entry's `ended`).
pub fn exit_owns(store: &Store) -> std::collections::BTreeSet<String> {
    read_exits(store).keys().cloned().collect()
}

/// The record of `seat`'s exit gone: an exit refused after all, or ended.
pub fn forget_exit(store: &Store, seat: &str) {
    store.locked(|| {
        let mut all = read_exits(store);
        all.remove(seat).is_some() && write_exits(store, &all)
    });
}

/// A verifier's or a check's seat left running by its exit: kept on the
/// record, so no older ending takes it after all, but counted again. `until`
/// is when a check's seat kept for its user is ended all the same.
fn mark_left(store: &Store, seat: &str, until: Option<i64>) {
    store.locked(|| {
        let mut all = read_exits(store);
        let Some(e) = all.get_mut(seat).and_then(|e| e.as_object_mut()) else { return false };
        e.insert("left".into(), serde_json::Value::Bool(true));
        if let Some(u) = until {
            e.insert("until".into(), serde_json::json!(u));
        }
        write_exits(store, &all)
    });
}

/// Every accepted exit's seat, tried once each tick. Returns the rows whose
/// seat was ended, or found gone.
fn exits(store: &Store, seats: &dyn Seats) -> std::collections::BTreeSet<String> {
    let mut ended = std::collections::BTreeSet::new();
    for seat in exit_owns(store) {
        let row = read_exits(store).get(&seat).and_then(|e| e["row"].as_str().map(str::to_string));
        let line = end_exit(store, seats, &seat);
        if let (Some(row), Some(line)) = (row, line) {
            if line.starts_with(EXIT_ENDED) || line.starts_with(EXIT_GONE) {
                ended.insert(row);
            }
        }
    }
    ended
}

/// End the seat of an accepted exit — member, verifier or check — by ending.rs's
/// own rules: never a governor seat, never one a turn began at since the exit
/// was accepted ([`Seats::turn_began_since`], a backend that cannot say holds),
/// and never mid-turn. Its pids are read before the despawn and confirmed gone
/// after it ([`verifier_pids`], [`confirm_gone`]); the **tree is kept**, which a
/// verifier reads in and the landing came from.
///
/// **The only ending such a seat has.** A verifier's goes through
/// [`crate::cycle::end_passes_keeping`], so its pass is written `ended` with
/// its spend, its runs and what it did, read off the seat before the despawn
/// clears them. A check's marks its barrier entry ended
/// ([`crate::barrier::mark_ended`]) and says what became of its copy. A seat
/// some other path ended first — [`Seats::absent`] says it is gone, or its pass
/// or entry is no longer standing — is said and forgotten, not retried.
///
/// **No wait counts**: a `not held` exit raised its own decision ask, and the
/// seat is ended behind it (D3) — the answer reopens the row on a fresh seat.
///
/// A turn in flight, or a seat nobody can read, passes by itself and is tried
/// again: at the seat's `Stop` by the helper `wsp submit` arranged, else on the
/// next tick. Everything else is said once on the row and in `cycle.log`. A
/// member's record then goes, so a seat left is counted again by what it is
/// doing; a verifier's or a check's left seat stays on the record, out of the
/// older endings' reach, until it is gone. `None` is not yet; `Some` is the
/// line said.
///
/// **A check's seat is never left without an end** (`compound-react-044`):
/// nobody types to a check after its verdict, so a backend that cannot say
/// whether anybody did ([`Left::Untold`]) does not hold it, and one a turn
/// began at is kept [`CHECK_KEPT_SECS`] past its exit — the line says until
/// when — and then ended by the tick, by the same guards less that one: never
/// mid-turn, never behind its own ask, never a governor seat.
pub fn end_exit(store: &Store, seats: &dyn Seats, seat: &str) -> Option<String> {
    let e = read_exits(store).get(seat).cloned()?;
    let row = e["row"].as_str().unwrap_or_default().to_string();
    let kind = e["kind"].as_str().unwrap_or("member").to_string();
    let at = e["at"].as_i64().unwrap_or(0);
    let check = kind == "check";
    let due = e["until"].as_i64().filter(|u| check && util::epoch_secs() >= *u);
    if e["left"].as_bool() == Some(true) {
        if seats.state(seat).is_none() && seats.absent(seat) {
            forget_exit(store, seat);
            return None;
        }
        due?;
    }
    let state = seats.state(seat);
    if state.is_none() && seats.absent(seat) {
        return Some(said_exit(store, seat, &row, &kind, &format!("{EXIT_GONE} {seat} ({kind}) was ended by something else, or closed by hand")));
    }
    if !still_standing(store, seat, &row, &kind) {
        return Some(said_exit(store, seat, &row, &kind, &format!("{EXIT_GONE} {seat} ({kind}) was already ended, and its record says so")));
    }
    let reading = Reading {
        state,
        wait: None,
        governs: crate::place::governs(&store.governors(), &crate::place::Seat::new(seat)),
        typed: match (check, due) {
            (true, Some(_)) => Some(false),
            (true, None) => seats.turn_began_since(store, seat, at).or(Some(false)),
            (false, _) => seats.turn_began_since(store, seat, at),
        },
        pids: seats.pids(seat),
    };
    let line = match left(&reading) {
        Some(why) if why.passes() => return None,
        Some(Left::Typed) if check => {
            let until = at + CHECK_KEPT_SECS;
            let line = format!(
                "{EXIT_LEFT} {seat} ({kind}): a turn began at it after the exit was accepted, so it is kept for whoever is using it until {}, and ended then",
                util::iso_at(until)
            );
            mark_left(store, seat, Some(until));
            return Some(said_exit(store, seat, &row, &kind, &line));
        }
        Some(why) => {
            let sentence = match why {
                Left::Typed => "a turn began at it after the exit was accepted, so somebody is using it and it is theirs to end".into(),
                Left::Untold => "it cannot say whether anybody has typed to it since the exit was accepted".into(),
                other => other.sentence(),
            };
            format!("{EXIT_LEFT} {seat} ({kind}): {sentence}")
        }
        None => {
            let pids = match verifier_pids(seats, seat) {
                Ok(p) => p,
                Err(why) if why.passes() => return None,
                Err(why) => return Some(said_exit(store, seat, &row, &kind, &format!("{EXIT_LEFT} {seat} ({kind}): {}", why.sentence()))),
            };
            let gone = matches!(state, Some(State::Gone | State::Empty));
            let ending = match kind.as_str() {
                "verifier" => verifier_ended(store, seats, seat, &row),
                "check" => check_ended(store, seats, seat, gone, &pids),
                _ => {
                    let claimed = store.claims().contains_key(&row);
                    match (claimed, gone) {
                        (true, _) => crate::cycle::despawned_keeping(store, &row, true),
                        (false, true) => Ok(()),
                        (false, false) => crate::cycle::despawn_seat_keeping(seat, true),
                    }
                    .and_then(|()| confirm_gone(seats, &pids))
                }
            };
            match ending {
                Ok(()) => match due {
                    Some(u) => format!(
                        "{EXIT_ENDED} {} ({kind}, {seat}), kept until {} for whoever was using it and ended then, no pid of it running and its tree kept",
                        util::iso_at(at),
                        util::iso_at(u)
                    ),
                    None => format!("{EXIT_ENDED} {} ({kind}, {seat}), no pid of it running and its tree kept", util::iso_at(at)),
                },
                Err(why) => format!("{EXIT_NOT_ENDED} ({kind}, {seat}) — {}", util::truncate(&why_not_ended(&why), 200)),
            }
        }
    };
    Some(said_exit(store, seat, &row, &kind, &line))
}

/// Whether the record a verifier's or a check's seat is ended by still holds it
/// standing: its pass on the member, its entry on the barrier. A member's is
/// its seat, read above.
fn still_standing(store: &Store, seat: &str, row: &str, kind: &str) -> bool {
    match kind {
        "verifier" => store
            .find_task(row)
            .is_some_and(|t| crate::verification::passes(&t).iter().any(|p| p.standing() && p.pane.as_deref() == Some(seat))),
        "check" => crate::barrier::seat_of(store, seat).is_some(),
        _ => true,
    }
}

/// A verifier's exit, ended through the pass's own ending so its end, spend,
/// runs and work are written on it — the tree kept.
pub(crate) fn verifier_ended(store: &Store, seats: &dyn Seats, seat: &str, row: &str) -> Result<(), String> {
    crate::cycle::end_passes_keeping(store, seats, row, true, |p| p.pane.as_deref() == Some(seat));
    let ending = store
        .find_task(row)
        .and_then(|t| crate::verification::passes(&t).into_iter().find(|p| p.pane.as_deref() == Some(seat)).map(|p| p.ending));
    match ending {
        Some(crate::verification::Ending::Ended) => Ok(()),
        Some(crate::verification::Ending::Failed(why)) => Err(why),
        _ => Err("its pass was not ended — it stays standing for `wsp despawn --pane`".into()),
    }
}

/// A check's exit: its seat ended with the tree left to [`crate::check_tree`]'s
/// sweep, its barrier entry marked ended, and what became of its copy said —
/// what `worklist advance --end-check-seat` did, which steps aside for this.
fn check_ended(store: &Store, seats: &dyn Seats, seat: &str, gone: bool, pids: &[u32]) -> Result<(), String> {
    let ended = match gone {
        true => Ok(()),
        false => crate::cycle::despawn_seat_keeping(seat, true),
    }
    .and_then(|()| confirm_gone(seats, pids));
    crate::barrier::mark_ended(store, seat, ended.is_ok());
    if !cfg!(test) {
        crate::check_tree::tidy(store, &[seat.to_string()]);
        crate::leg_tree::tidy(store, &[seat.to_string()]);
    }
    ended
}

/// Say `line` once on the row (where `row` is one) and in `cycle.log`, and let
/// the record go: what is said is the end of it, ended or left. A verifier's or
/// a check's seat left running keeps its record, marked left, so the older
/// endings still step aside for it.
fn said_exit(store: &Store, seat: &str, row: &str, kind: &str, line: &str) -> String {
    match line.starts_with(EXIT_LEFT) && kind != "member" {
        true => mark_left(store, seat, None),
        false => forget_exit(store, seat),
    }
    once(store, row, line);
    crate::store::log_line(store, &format!("{row}: {}", line.trim_start_matches("wsp: ")));
    if line.starts_with(EXIT_ENDED) {
        store.git_commit(&format!("wsp: {row}'s seat ended on its exit"));
    }
    line.to_string()
}

#[cfg(any(test, feature = "test-support"))]
#[cfg_attr(not(test), allow(unused_imports, dead_code))]
pub mod tests {
    use super::*;

    #[test]
    fn a_held_verdict_keeps_the_hold_texts_and_a_handed_pass_does_not_use_them() {
        let handed = Holds { commit: "abc1234".into(), at: 0, verdict: false, handed: true };
        let held = Holds { handed: false, verdict: true, ..handed.clone() };
        assert!(!handed.left_line().contains("verification holds") && !handed.kept_line().contains("verification holds"));
        assert_eq!((held.left_line(), held.kept_line()), (LEFT, KEPT));
    }

    #[test]
    fn an_ending_refused_with_directory_not_empty_says_the_tree_is_in_use() {
        let why = why_not_ended("could not remove tree: Directory not empty (os error 66)");
        assert!(why.contains("Directory not empty") && why.contains("the tree is in use"), "{why}");
        // The backend's end, refused on the seat's own directory, is not the tree (`wsp-085`).
        let why = why_not_ended("wsp: cpd-413 is still standing, so nothing was released: Directory not empty (os error 66)");
        assert!(why.contains("the seat's own directory") && !why.contains("the tree is in use"), "{why}");
        assert_eq!(why_not_ended("no such seat"), "no such seat");
    }
    use crate::cycle::tests::{DESPAWN_FAILS, ENDED as DESPAWNED, SAID, TOLD};
    use crate::model::Group;
    use crate::verification::Ending;
    use std::collections::BTreeMap;

    /// Seats scripted per seat: what each reads, whether a turn began since the
    /// verdict, its pids — and which pids are still running after an ending.
    #[derive(Default)]
    pub struct Fake {
        state: BTreeMap<String, State>,
        typed: BTreeMap<String, bool>,
        pids: BTreeMap<String, Vec<u32>>,
        survives: Vec<u32>,
        census: Option<Vec<(String, String)>>,
        /// Seats every backend says are gone.
        absent: Vec<String>,
    }

    impl Fake {
        /// `cpd-1` the member and `cpd-2` the verifier, both idle, nobody has
        /// typed to either, each with a pid that exits when it is ended.
        pub fn at_rest() -> Fake {
            let mut f = Fake::default();
            for (seat, pid) in [("cpd-1", 101), ("cpd-2", 202)] {
                f.state.insert(seat.into(), State::Idle);
                f.typed.insert(seat.into(), false);
                f.pids.insert(seat.into(), vec![pid, pid + 1]);
            }
            f
        }

        fn with(mut self, seat: &str, s: State) -> Fake {
            self.state.insert(seat.into(), s);
            self
        }
    }

    impl Seats for Fake {
        fn state(&self, seat: &str) -> Option<State> {
            self.state.get(seat).copied()
        }
        fn turn_began_since(&self, _store: &Store, seat: &str, _since: i64) -> Option<bool> {
            self.typed.get(seat).copied()
        }
        fn pids(&self, seat: &str) -> Option<Vec<u32>> {
            self.pids.get(seat).cloned()
        }
        fn running(&self, pids: &[u32]) -> Vec<u32> {
            pids.iter().copied().filter(|p| self.survives.contains(p)).collect()
        }
        fn census(&self) -> Option<Vec<(String, String)>> {
            self.census.clone()
        }
        fn absent(&self, seat: &str) -> bool {
            self.absent.iter().any(|s| s == seat)
        }
    }

    thread_local! {
        /// Set by a test that wants the tick's finished-tree scan
        /// ([`super::scans_finished`]) over a tree of its own.
        pub(super) static SCANS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }

    pub fn drain<T>(cell: &'static std::thread::LocalKey<std::cell::RefCell<Vec<T>>>) -> Vec<T> {
        cell.with(|c| c.borrow_mut().drain(..).collect())
    }

    /// A running list whose one member `m-1` landed `abc1234` and is at
    /// `review`, claimed on `cpd-1`, with one pass in its `## Verification`
    /// that read that commit and holds — its verifier still standing in
    /// `cpd-2`, as `wsp-188` leaves it until the next tick.
    pub fn verified(tag: &str) -> (util::Isolated, Store) {
        drain(&DESPAWNED);
        drain(&SAID);
        drain(&TOLD);
        DESPAWN_FAILS.with(|f| *f.borrow_mut() = None);
        let env = util::isolated(&format!("ending-{tag}"));
        let store = Store::at(env.home(), env.state());
        store.ensure_dirs().unwrap();
        let mut m = Task::new("m-1", "m-1");
        m.set_status(Status::Review);
        crate::log::note(&store, &mut m, &format!("{} abc1234", crate::repair::LANDED)).unwrap();
        set_pass(&store, crate::verification::State::Holds);
        let mut w = Worklist::new("run", "run");
        w.set_status(WorklistStatus::Running);
        w.set_groups(&[Group { members: vec!["m-1".into()], agent: "claude".into(), ..Group::default() }]);
        store.save_worklist(&w).unwrap();
        store.set_claim("m-1", serde_json::json!({ "workspace": "cpd-1" }));
        store.set_binding("cpd-1", serde_json::json!({ "task_id": "m-1" }));
        (env, store)
    }

    /// `m-1`'s one pass, at `state`.
    pub fn set_pass(store: &Store, state: crate::verification::State) {
        let mut m = store.find_task("m-1").unwrap();
        let mut p = crate::verification::Pass::opened(Some("abc1234".into()), None);
        p.at = "2026-10-06T09:00:00Z".into();
        p.pane = Some("cpd-2".into());
        p.state = state;
        p.decided = (state != crate::verification::State::Running).then(|| "2026-10-06T09:30:00Z".into());
        crate::verification::write(&mut m, &[p]);
        store.save_task(&m).unwrap();
        // This state dir opened the verifier's seat (`wsp-1221`): an ending reads
        // only the passes it seated.
        crate::leg_seat::record_pass(store, "m-1", "cpd-2");
    }

    /// One repair pass, in its order: `wsp-188` ends the verifier seats whose
    /// verdict is in, and then this module ends the members.
    pub fn pass(store: &Store, seats: &Fake) {
        crate::cycle::passes_finished(store, seats);
        tick(store, seats);
    }

    pub fn log_of(store: &Store, id: &str) -> String {
        store.find_task(id).unwrap().section("Log").unwrap_or_default().to_string()
    }

    pub fn member_ended() -> bool {
        drain(&DESPAWNED).contains(&"m-1".to_string())
    }

    #[test]
    fn a_holds_verdict_ends_the_member_and_the_verifier_exactly_once() {
        let (_env, store) = verified("holds");
        let seats = Fake::at_rest();
        pass(&store, &seats);
        assert_eq!(drain(&DESPAWNED), vec!["cpd-2".to_string(), "m-1".to_string()], "the verifier's pane and the member's agent");
        assert_eq!(verifier_ending(&store), Ending::Ended, "pids 202 and 203 read before, and neither running after");
        let log = log_of(&store, "m-1");
        assert_eq!(log.matches("ended: verification holds at abc1234").count(), 1, "{log}");
        assert_eq!(store.find_task("m-1").unwrap().status(), Status::Review, "ending its agent is not done, which is Ed's");

        // `wsp despawn` would have released the claim; a second pass that
        // still finds it — a despawn that lied — ends nothing a second time.
        pass(&store, &seats);
        assert!(drain(&DESPAWNED).is_empty(), "the row's record and the pass's are what make it once");
        assert_eq!(log_of(&store, "m-1").matches("ended: verification holds").count(), 1);
    }

    /// `wsp-428`: compounding-117's seat stood 55 minutes after its verdict
    /// because a dev server of its own was running.
    #[test]
    fn a_verified_member_with_a_shell_of_its_own_running_is_ended() {
        struct Shelled(Fake);
        impl Seats for Shelled {
            fn state(&self, seat: &str) -> Option<State> {
                self.0.state(seat)
            }
            fn turn_began_since(&self, store: &Store, seat: &str, since: i64) -> Option<bool> {
                self.0.turn_began_since(store, seat, since)
            }
            fn pids(&self, seat: &str) -> Option<Vec<u32>> {
                self.0.pids(seat)
            }
            fn running(&self, pids: &[u32]) -> Vec<u32> {
                self.0.running(pids)
            }
            fn shells(&self, seats: &[&str]) -> crate::waiting::Shells {
                match seats.contains(&"cpd-1") {
                    true => crate::waiting::Shells::one("cpd-1", 1),
                    false => Default::default(),
                }
            }
        }
        let (_env, store) = verified("shelled");
        tick(&store, &Shelled(Fake::at_rest()));
        assert!(member_ended(), "its work is in; the shell goes with the seat");
    }

    #[test]
    fn a_blocks_verdict_leaves_the_member_alone() {
        let (_env, store) = verified("blocks");
        set_pass(&store, crate::verification::State::Blocks);
        pass(&store, &Fake::at_rest());
        assert!(!member_ended(), "the member is where a fix is made from");
    }

    #[test]
    fn a_verdict_a_later_landing_superseded_ends_nothing() {
        let (_env, store) = verified("superseded");
        let mut m = store.find_task("m-1").unwrap();
        crate::log::note(&store, &mut m, &format!("{} def5678", crate::repair::LANDED)).unwrap();
        pass(&store, &Fake::at_rest());
        assert!(!member_ended(), "abc1234 held, and def5678 has not been read");

        set_pass(&store, crate::verification::State::Superseded);
        pass(&store, &Fake::at_rest());
        assert!(!member_ended(), "a pass wsp-188 marked superseded is no verdict at all");
    }

    /// `wsp-430`: the member's seat ends when its verifier's pass is open, and
    /// the tree is kept for the verifier to read in; the verifier is not ended.
    #[test]
    fn a_member_is_ended_when_its_verifier_has_the_work_and_its_tree_is_kept() {
        let (_env, store) = verified("running");
        set_pass(&store, crate::verification::State::Running);
        drain(&crate::cycle::tests::KEPT);
        let seats = Fake::at_rest();
        pass(&store, &seats);
        assert_eq!(drain(&DESPAWNED), vec!["m-1".to_string()], "the member, and not the verifier that is reading");
        assert_eq!(drain(&crate::cycle::tests::KEPT), vec!["m-1".to_string()], "with --keep-tree");
        let log = log_of(&store, "m-1");
        assert_eq!(log.matches("ended: handed to its verifier at abc1234").count(), 1, "{log}");
        assert_eq!(store.find_task("m-1").unwrap().status(), Status::Review);
        pass(&store, &seats);
        assert!(drain(&DESPAWNED).is_empty(), "once");
    }

    /// `wsp-853`: wsp-490's cpd-726 was still in a turn when its verifier
    /// started, so it was not handed over; the trunk had moved, so the hold
    /// landed the work rebased. That commit is the verdict's own, and the next
    /// tick ends the seat. A landing past it is still unread.
    #[test]
    fn a_member_in_a_turn_when_its_verifier_started_is_ended_after_a_hold_that_landed_it_rebased() {
        let (_env, store) = verified("rebased-hold");
        set_pass(&store, crate::verification::State::Running);
        pass(&store, &Fake::at_rest().with("cpd-1", State::Working));
        assert!(!member_ended(), "mid-turn as the verifier starts");

        set_pass(&store, crate::verification::State::Holds);
        let mut m = store.find_task("m-1").unwrap();
        let mut ps = crate::verification::passes(&m);
        ps[0].landed = Some("def5678".into());
        crate::verification::write(&mut m, &ps);
        crate::log::note(&store, &mut m, &format!("{} def5678", crate::repair::LANDED)).unwrap();
        drain(&SAID);
        pass(&store, &Fake::at_rest());
        assert!(member_ended(), "the commit the hold landed is the work it read");
        let log = log_of(&store, "m-1");
        assert_eq!(log.matches("ended: verification holds at abc1234").count(), 1, "{log}");
        let said = drain(&SAID);
        assert!(said.iter().any(|l| l.contains("m-1 (cpd-1) ended — verification holds at abc1234")), "{said:?}");
    }

    /// `wsp-430`: a block after the seat has gone starts a rework seat, whose
    /// brief ends in the verdict as what is owed.
    #[test]
    fn a_blocked_member_whose_seat_was_handed_over_gets_a_rework_seat_with_the_verdict() {
        let (_env, store) = verified("rework");
        set_pass(&store, crate::verification::State::Running);
        pass(&store, &Fake::at_rest());
        assert!(member_ended());
        // What `wsp despawn` does after the ending the test records.
        store.clear_claim("m-1");
        store.clear_binding("cpd-1");
        crate::verification::record(&store, "m-1", crate::verification::State::Blocks, "the install is missing", Some("cpd-2"), None).unwrap();
        let w = store.worklist("run").unwrap();
        drain(&crate::cycle::tests::SPAWNED);
        crate::cycle::step(&store, &w, &crate::cycle::tests::Blind);
        assert_eq!(drain(&crate::cycle::tests::SPAWNED), vec![("m-1".to_string(), "claude".to_string())], "a rework seat, on the member's own kind");
        let log = log_of(&store, "m-1");
        assert!(log.contains("sent back:") && log.contains("the install is missing"), "{log}");
        assert_eq!(store.find_task("m-1").unwrap().status(), Status::Doing);
    }

    /// `wsp-430`: a typed-to seat is somebody's.
    #[test]
    fn a_member_someone_typed_to_since_its_review_is_not_handed_over() {
        let (_env, store) = verified("typed");
        set_pass(&store, crate::verification::State::Running);
        let mut seats = Fake::at_rest();
        seats.typed.insert("cpd-1".into(), true);
        pass(&store, &seats);
        pass(&store, &seats);
        assert!(!member_ended());
        let told = drain(&TOLD);
        assert_eq!(told.len(), 1, "with no verdict it is left, and said once: {told:?}");
        assert!(told[0].contains("theirs to end"), "{}", told[0]);
    }

    #[test]
    fn a_pass_that_read_another_commit_than_the_member_is_at_is_not_its_verifier() {
        let (_env, store) = verified("moved");
        set_pass(&store, crate::verification::State::Running);
        let mut m = store.find_task("m-1").unwrap();
        crate::log::note(&store, &mut m, &format!("{} def5678", crate::repair::LANDED)).unwrap();
        pass(&store, &Fake::at_rest());
        assert!(!member_ended(), "the pass read abc1234 and the member is at def5678");
    }

    /// "Typed since the verdict" is measured from when the verdict was
    /// recorded: a turn between opening the pass and its verdict is the member
    /// answering its own verifier, not a person picking the agent up.
    #[test]
    fn typed_since_is_measured_from_the_verdict_not_from_the_opening() {
        let (_env, store) = verified("decided");
        let m = store.find_task("m-1").unwrap();
        let h = holds(&store.tasks(), &m).unwrap();
        assert_eq!(h.at, util::epoch_of("2026-10-06T09:30:00Z"));
        assert_eq!(h.commit, "abc1234");
    }

    #[test]
    fn a_member_mid_turn_is_left_and_ended_on_the_tick_after_it_settles() {
        let (_env, store) = verified("turn");
        pass(&store, &Fake::at_rest().with("cpd-1", State::Working));
        assert_eq!(drain(&DESPAWNED), vec!["cpd-2".to_string()], "only the verifier, whose turn is over");
        assert!(drain(&TOLD).is_empty(), "a turn passes by itself and nobody is told about it");
        pass(&store, &Fake::at_rest());
        assert_eq!(drain(&DESPAWNED), vec!["m-1".to_string()], "the verifier was ended once, on the tick before");
    }

    #[test]
    fn a_member_on_a_prompt_is_left_alone() {
        let (_env, store) = verified("prompt");
        tick(&store, &Fake::at_rest().with("cpd-1", State::Blocked));
        assert!(!member_ended(), "a dialog only a person can answer");
    }

    #[test]
    fn a_member_behind_its_own_open_ask_is_left_alone() {
        let (_env, store) = verified("ask");
        let q = crate::message::Message::question(
            crate::message::Party::pane("cpd-1", ""),
            crate::message::Kind::Note,
            "which of the two?",
            crate::message::Waiting::new("cpd-1", "m-1"),
        )
        .about(crate::message::About::Task("m-1".into()));
        store.save_message(&q).unwrap();
        let asks = crate::waiting::Asks::read(&store);
        assert!(asks.of("cpd-1", "m-1").is_some(), "the fixture is an open ask the one reading sees");
        tick(&store, &Fake::at_rest());
        assert!(!member_ended(), "idle on screen, and waiting on an answer");
    }

    /// `m-1` made a retro run, its pass decided `ago` seconds before now.
    pub fn retro(store: &Store, ago: i64) {
        name_retro(store);
        decided_ago(store, ago);
    }

    fn tag_retro(store: &Store) {
        let mut m = store.find_task("m-1").unwrap();
        m.tags.push(RETRO_TAG.into());
        store.save_task(&m).unwrap();
    }

    /// `m-1` tagged `retro` and named as a list's retro.
    fn name_retro(store: &Store) {
        tag_retro(store);
        let mut of = Worklist::new("of", "of");
        of.retro = Some(("2026-11-23T10:00:00Z".into(), "m-1".into()));
        store.save_worklist(&of).unwrap();
    }

    /// `wsp-1200`: at an ending with no verdict (handed to its verifier), a
    /// seat somebody typed to is left like any member's where the row is only
    /// tagged `retro`, and kept with a named end where a list names it as its
    /// retro.
    #[test]
    fn only_a_row_a_list_names_as_its_retro_has_its_seat_ended_as_one() {
        for named in [false, true] {
            let (_env, store) = verified(&format!("tagged-{named}"));
            set_pass(&store, crate::verification::State::Running);
            match named {
                true => name_retro(&store),
                false => tag_retro(&store),
            }
            // A review now, so the hour a retro's seat is kept has not gone by.
            let mut m = store.find_task("m-1").unwrap();
            crate::log::note(&store, &mut m, "review: done").unwrap();
            let mut seats = Fake::at_rest();
            seats.typed.insert("cpd-1".into(), true);
            drain(&SAID);
            pass(&store, &seats);
            assert!(!member_ended(), "named {named}: typed to, so not ended now");
            let said = drain(&SAID);
            assert_eq!(said.iter().any(|l| l.contains("is kept")), named, "{said:?}");
            assert_eq!(said.iter().any(|l| l.contains("left running")), !named, "{said:?}");
        }
    }

    /// `compound-react-157`: a member handed to a pass still running, its seat
    /// typed to, is left running with a line that says it is handed to its
    /// verifier — not that verification holds — on the row and in `cycle.log`,
    /// once however many passes read it. A retro the list names is kept the
    /// same way.
    #[test]
    fn a_handed_over_member_left_running_is_not_logged_as_a_hold() {
        for (named, text) in [(false, "the member is handed to its verifier and the agent is left running"), (true, "the member is handed to its verifier and the agent is kept")] {
            let (_env, store) = verified(&format!("handed-{named}"));
            set_pass(&store, crate::verification::State::Running);
            if named {
                name_retro(&store);
            }
            let mut m = store.find_task("m-1").unwrap();
            crate::log::note(&store, &mut m, "review: done").unwrap();
            let mut seats = Fake::at_rest();
            seats.typed.insert("cpd-1".into(), true);
            drain(&SAID);
            pass(&store, &seats);
            pass(&store, &seats);
            let said = drain(&SAID);
            let log = log_of(&store, "m-1");
            assert_eq!(said.iter().filter(|l| l.contains(text)).count(), 1, "named {named}: {said:?}");
            assert_eq!(log.lines().filter(|l| l.contains(text)).count(), 1, "named {named}: {log}");
            assert!(!said.iter().any(|l| l.contains("verification holds")), "named {named}: {said:?}");
            assert!(!log.contains("verification holds"), "named {named}: {log}");
        }
    }

    /// `wsp-799`: a row that is no retro, whose verifier holds, has its seat
    /// ended by the next tick — claim released by the despawn — though its
    /// backend cannot say whether anybody typed to it. A seat in a turn, or
    /// behind a prompt, is still held.
    #[test]
    fn a_verified_row_that_is_no_retro_has_its_seat_ended_on_the_next_tick() {
        let (_env, store) = verified("not-retro");
        decided_ago(&store, 30);
        let mut working = Fake::at_rest().with("cpd-1", State::Working);
        working.typed.remove("cpd-1");
        pass(&store, &working);
        assert!(!member_ended(), "a turn in progress holds it");
        let mut blocked = Fake::at_rest().with("cpd-1", State::Blocked);
        blocked.typed.remove("cpd-1");
        pass(&store, &blocked);
        assert!(!member_ended(), "a prompt only a person answers holds it");

        let mut seats = Fake::at_rest();
        seats.typed.remove("cpd-1");
        drain(&SAID);
        drain(&crate::cycle::tests::KEPT);
        pass(&store, &seats);
        assert!(member_ended(), "a verified seat is not held by a doubt nobody will resolve");
        assert!(drain(&crate::cycle::tests::KEPT).is_empty(), "a tree with nothing unlanded is despawn's to take");
        let said = drain(&SAID);
        assert!(
            said.iter().any(|l| l.contains("m-1 (cpd-1) ended — verification holds at abc1234") && l.contains("nobody could say")),
            "{said:?}"
        );
        assert!(!said.iter().any(|l| l.contains("left running")), "{said:?}");
        let log = log_of(&store, "m-1");
        assert!(log.contains("ended: verification holds at abc1234") && !log.contains("left running"), "{log}");
    }

    /// `wsp-799`: a seat somebody typed to after the verdict is theirs for
    /// [`VERDICT_KEPT_SECS`], said once with the time it ends — and ended then.
    #[test]
    fn a_seat_typed_to_after_its_verdict_is_kept_until_a_time_it_names_and_ended_then() {
        let (_env, store) = verified("typed-kept");
        decided_ago(&store, 60);
        let mut seats = Fake::at_rest();
        seats.typed.insert("cpd-1".into(), true);
        drain(&SAID);
        pass(&store, &seats);
        drain(&DESPAWNED);
        pass(&store, &seats);
        assert!(!member_ended(), "kept for whoever is using it");
        let decided = util::epoch_of(crate::verification::passes(&store.find_task("m-1").unwrap())[0].decided.as_deref().unwrap());
        let until = util::iso_at(decided + VERDICT_KEPT_SECS);
        let said = drain(&SAID);
        let kept: Vec<_> = said.iter().filter(|l| l.contains("is kept")).collect();
        assert_eq!(kept.len(), 1, "said once: {said:?}");
        assert!(kept[0].contains(&format!("until {until}")) && !kept[0].contains("left running"), "{}", kept[0]);
        let told = drain(&TOLD);
        assert_eq!(told.iter().filter(|t| t.contains(&until)).count(), 1, "{told:?}");

        // Past the time it named, the same typed-to seat is ended, though
        // never mid-turn.
        decided_ago(&store, VERDICT_KEPT_SECS + 60);
        let working = Fake::at_rest().with("cpd-1", State::Working);
        pass(&store, &working);
        assert!(!member_ended(), "a turn in progress holds it past its time");
        pass(&store, &seats);
        assert!(member_ended(), "kept until a set time, not for ever");
        let said = drain(&SAID);
        assert!(said.iter().any(|l| l.contains("m-1 (cpd-1) ended") && l.contains("kept until")), "{said:?}");
    }

    /// `wsp-1204`: a turn wsp's own queued sentence began is nobody typing, by
    /// the time it was typed or by the order that carried it. A second turn
    /// beside it is somebody's.
    #[test]
    fn a_turn_wsps_own_queued_sentence_began_does_not_keep_the_seat() {
        for (name, starts, ends) in [
            ("typed", vec![(10, None)], true),
            ("ordered", vec![(500, Some("o-wsp")), (501, None)], true),
            ("person-after", vec![(10, None), (30, None)], false),
            ("person-before", vec![(-5, None), (4, None)], false),
            ("person-late", vec![(300, None)], false),
            ("another-order", vec![(500, Some("o-person"))], false),
        ] {
            let (_env, store) = verified(&format!("wsp-typed-{name}"));
            decided_ago(&store, 900);
            let m = store.find_task("m-1").unwrap();
            let decided = holds(&store.tasks(), &m).unwrap().at;
            let path = crate::fold::turns_path(&store.state, "h");
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            let list: Vec<_> = starts.iter().map(|(at, o)| serde_json::json!({ "at": decided + at, "order": o })).collect();
            let began = decided + starts.last().unwrap().0;
            std::fs::write(&path, serde_json::json!({ "cpd-1": { "began": began, "starts": list } }).to_string()).unwrap();
            // "person-before": wsp's typing was spent on a turn before the verdict.
            let typed = if name == "person-before" { -6 } else { 9 };
            crate::sent::wsp_typed(&store, "cpd-1", decided + typed);
            crate::sent::wsp_ordered(&store, "cpd-1", "o-wsp");
            let mut seats = Fake::at_rest();
            seats.typed.insert("cpd-1".into(), true);
            drain(&DESPAWNED);
            pass(&store, &seats);
            pass(&store, &seats);
            assert_eq!(member_ended(), ends, "{name}");
        }
    }

    /// `wsp-344`: the seat ended on its verdict keeps its tree when the row's
    /// branch holds commits the trunk has not got.
    #[test]
    fn a_verified_rows_idle_seat_is_ended_keeping_a_tree_with_unlanded_work() {
        let (env, store) = verified("unlanded");
        let repo = env.path("repo");
        std::fs::create_dir_all(&repo).unwrap();
        crate::testkit::repo(&repo);
        let git = |args: &[&str]| {
            let ok = wsp_base::calls::Command::new("git")
                .arg("-C")
                .arg(&repo)
                .args(args)
                .env_remove("GIT_INDEX_FILE")
                .env("GIT_AUTHOR_NAME", "t")
                .env("GIT_AUTHOR_EMAIL", "t@t")
                .env("GIT_COMMITTER_NAME", "t")
                .env("GIT_COMMITTER_EMAIL", "t@t")
                .status()
                .unwrap();
            assert!(ok.success(), "git {args:?}");
        };
        git(&["commit", "--quiet", "--allow-empty", "-m", "first"]);
        git(&["branch", "m-1"]);
        git(&["checkout", "--quiet", "m-1"]);
        git(&["commit", "--quiet", "--allow-empty", "-m", "work the trunk has not got"]);
        git(&["checkout", "--quiet", "master"]);
        let mut p = crate::model::Project::new("p");
        p.roots = vec![repo.display().to_string()];
        store.save_project(&p).unwrap();
        let mut m = store.find_task("m-1").unwrap();
        m.project = Some("p".into());
        store.save_task(&m).unwrap();
        assert!(crate::worklist::holds_unlanded(&store, "m-1"));
        decided_ago(&store, 30);

        let mut seats = Fake::at_rest();
        seats.typed.remove("cpd-1");
        drain(&SAID);
        drain(&crate::cycle::tests::KEPT);
        pass(&store, &seats);
        assert!(member_ended());
        assert_eq!(drain(&crate::cycle::tests::KEPT), vec!["m-1".to_string()], "ended with --keep-tree");
        assert!(drain(&SAID).iter().any(|l| l.contains("its tree kept")));
    }

    /// `wsp-333`'s third item: retro-8's cycle.log is already written and
    /// cannot be rebuilt, so this replays its two cases through the new code.
    /// compound-react-040 (seat cpd-115) stood 6h44m past its verdict and
    /// wsp-309 (seat cpd-157) 2h21m, each "verification holds and the agent is
    /// left running" because its backend could not say whether anybody had
    /// typed to it. The conditions are theirs: a retro row whose verifier
    /// holds, a seat at rest, and ticks every five minutes from a minute after
    /// the verdict across the whole window each stood. With the seat unable to
    /// say, it is ended on the first tick; with a turn begun at it after the
    /// verdict, it is kept with the time named, once, and ended on the first
    /// tick past that time. In neither is a "left running" line written.
    #[test]
    fn retro_8s_two_seats_replayed_across_their_windows_are_ended_or_kept_with_a_named_end_and_never_left_running() {
        for (row, window) in [("compound-react-040", 6 * 3600 + 44 * 60), ("wsp-309", 2 * 3600 + 21 * 60)] {
            for typed in [None, Some(true)] {
                // The env lock `verified` holds is what makes the clock below
                // this test's alone; the guard puts it back however it ends.
                let (_env, store) = verified(&format!("replay-{row}-{typed:?}"));
                struct Clock;
                impl Drop for Clock {
                    fn drop(&mut self) {
                        std::env::remove_var("WSP_TEST_NOW");
                    }
                }
                let _clock = Clock;
                // One read of the clock, pinned, so the hold's `decided` and the
                // `until` expected below come from the same second however long
                // the test stalls between them.
                let verdict = util::epoch_secs();
                std::env::set_var("WSP_TEST_NOW", verdict.to_string());
                retro(&store, 0);
                let mut seats = Fake::at_rest();
                match typed {
                    None => drop(seats.typed.remove("cpd-1")),
                    Some(t) => drop(seats.typed.insert("cpd-1".into(), t)),
                }
                drain(&SAID);
                drain(&TOLD);
                let mut said = Vec::new();
                let mut ended_at = None;
                for ago in std::iter::once(60).chain((300..=window).step_by(300)) {
                    // The verdict stands where it was; the run's clock moves on.
                    std::env::set_var("WSP_TEST_NOW", (verdict + ago).to_string());
                    pass(&store, &seats);
                    said.extend(drain(&SAID));
                    if member_ended() {
                        assert!(ended_at.is_none(), "{row}: ended once");
                        ended_at = Some(ago);
                    }
                }
                let case = format!("{row}, typed {typed:?}");
                let ended_at = ended_at.unwrap_or_else(|| panic!("{case}: the seat is ended inside the window: {said:#?}"));
                match typed {
                    None => assert_eq!(ended_at, 60, "{case}: ended on the first tick after the hold"),
                    Some(_) => {
                        assert!(ended_at >= VERDICT_KEPT_SECS && ended_at < VERDICT_KEPT_SECS + 300, "{case}: kept until the time named, then ended: {ended_at}s");
                        let kept: Vec<_> = said.iter().filter(|l| l.contains("is kept")).collect();
                        assert_eq!(kept.len(), 1, "{case}: the keep said once: {said:#?}");
                        let until = util::iso_at(verdict + VERDICT_KEPT_SECS);
                        assert!(kept[0].contains(&format!("kept for whoever is using it until {until}")), "{case}: names its end: {}", kept[0]);
                    }
                }
                assert!(said.iter().any(|l| l.contains("m-1 (cpd-1) ended")), "{case}: {said:#?}");
                assert!(!said.iter().any(|l| l.contains("left running")), "{case}: no left-running line in cycle.log: {said:#?}");
                assert!(!log_of(&store, "m-1").contains(LEFT), "{case}: none on the row");
                assert!(!drain(&TOLD).iter().any(|t| t.contains("left running")), "{case}: none to the governor");
            }
        }
    }

    /// `m-1`'s pass decided `ago` seconds before now, its tags left alone.
    pub fn decided_ago(store: &Store, ago: i64) {
        let mut m = store.find_task("m-1").unwrap();
        let mut ps = crate::verification::passes(&m);
        ps[0].decided = Some(util::iso_at(util::epoch_secs() - ago));
        crate::verification::write(&mut m, &ps);
        store.save_task(&m).unwrap();
    }

    #[test]
    fn a_governor_seat_is_never_ended_whatever_row_it_is_bound_to() {
        let (_env, store) = verified("governor");
        store.set_governor("run", serde_json::json!({ "workspace": "cpd-1", "pane": "cpd-1" }));
        tick(&store, &Fake::at_rest());
        assert!(!member_ended());
    }

    #[test]
    fn a_despawn_that_fails_is_logged_and_told_once_and_not_retried() {
        let (_env, store) = verified("fails");
        DESPAWN_FAILS.with(|f| *f.borrow_mut() = Some("no such seat".into()));
        let seats = Fake::at_rest();
        tick(&store, &seats);
        tick(&store, &seats);
        tick(&store, &seats);
        let told = drain(&TOLD);
        assert_eq!(told.iter().filter(|t| t.contains("ending its agent")).count(), 1, "{told:?}");
        assert!(drain(&SAID).iter().any(|l| l.contains("could not end m-1") && l.contains("no such seat")));
        let log = log_of(&store, "m-1");
        assert_eq!(log.matches("could not end m-1").count(), 1, "{log}");
        assert!(!log.contains("ended: verification holds"), "a failure is not an ending");
    }

    #[test]
    fn an_ending_is_recorded_only_once_no_pid_of_the_agent_is_running() {
        let (_env, store) = verified("pid");
        let mut seats = Fake::at_rest();
        seats.survives = vec![102];
        tick(&store, &seats);
        let log = log_of(&store, "m-1");
        assert!(!log.contains("ended: verification holds"), "the seat closed and pid 102 did not: {log}");
        assert!(log.contains("pid 102 is still running"), "{log}");
        assert_eq!(drain(&TOLD).iter().filter(|t| t.contains("102")).count(), 1);
    }

    /// `m-1` as `wsp-340` found five: landed, at review, its verdict holding, and
    /// its claim and binding let go — the pane still open at `cpd-1`.
    pub fn released(tag: &str) -> (util::Isolated, Store, Fake) {
        let (env, store) = verified(tag);
        let mut m = store.find_task("m-1").unwrap();
        m.log("claimed by pane cpd-1 · spawned at sonnet/high");
        crate::log::note(&store, &mut m, "released after 1h · ran sonnet-5-5/high · 9 turns").unwrap();
        store.clear_claim("m-1");
        store.clear_binding("cpd-1");
        let mut seats = Fake::at_rest();
        seats.census = Some(vec![("cpd-1".into(), "m-1 · title".into())]);
        (env, store, seats)
    }

    #[test]
    fn a_pane_released_at_review_is_ended_once() {
        let (_env, store, seats) = released("released");
        tick(&store, &seats);
        assert!(drain(&DESPAWNED).contains(&"cpd-1".to_string()), "no claim and no binding to find it by, and it is ended");
        assert_eq!(log_of(&store, "m-1").matches("ended: verification holds at abc1234").count(), 1);
        tick(&store, &seats);
        assert!(drain(&DESPAWNED).is_empty(), "the row's record makes it once");
    }

    #[test]
    fn a_released_pane_another_row_holds_is_not_the_members() {
        let (_env, store, seats) = released("released-taken");
        store.set_binding("cpd-1", serde_json::json!({ "task_id": "m-2" }));
        tick(&store, &seats);
        assert!(drain(&DESPAWNED).is_empty(), "the pane went on to another row");
    }

    #[test]
    fn a_pane_that_was_never_the_members_claim_or_is_labelled_for_another_row_is_left() {
        let (_env, store, mut seats) = released("released-other");
        seats.census = Some(vec![("cpd-1".into(), "m-2 · title".into())]);
        tick(&store, &seats);
        assert!(drain(&DESPAWNED).is_empty(), "labelled for another row");
        seats.census = Some(vec![("cpd-9".into(), "m-1 · title".into())]);
        seats.state.insert("cpd-9".into(), State::Idle);
        tick(&store, &seats);
        assert!(drain(&DESPAWNED).is_empty(), "its claim was made from cpd-1, not cpd-9");
    }

    #[test]
    fn a_released_pane_mid_turn_is_left() {
        let (_env, store, seats) = released("released-turn");
        tick(&store, &seats.with("cpd-1", State::Working));
        assert!(drain(&DESPAWNED).is_empty());
    }

    #[test]
    fn a_released_pane_with_no_census_is_left() {
        let (_env, store, mut seats) = released("released-blind");
        seats.census = None;
        tick(&store, &seats);
        assert!(drain(&DESPAWNED).is_empty(), "nobody answered, so there is nothing to sweep");
    }

    pub fn verifier_ending(store: &Store) -> Ending {
        crate::verification::passes(&store.find_task("m-1").unwrap())[0].ending.clone()
    }

    #[test]
    fn a_verifier_whose_pid_outlives_its_pane_is_a_failed_ending_told_once() {
        let (_env, store) = verified("vpid");
        let mut seats = Fake::at_rest();
        seats.survives = vec![203];
        pass(&store, &seats);
        assert!(
            matches!(verifier_ending(&store), Ending::Failed(why) if why.contains("pid 203 is still running")),
            "the pane closed and 203 did not: that is not an ending"
        );
        assert_eq!(drain(&TOLD).iter().filter(|t| t.contains("verifier of m-1") && t.contains("203")).count(), 1);
        drain(&DESPAWNED);
        // The pane did close: every backend says so. Another despawn would not
        // end pid 203, so it is not tried (`wsp-092` retries a seat still there).
        seats.absent = vec!["cpd-2".into()];
        pass(&store, &seats);
        assert!(!drain(&DESPAWNED).contains(&"cpd-2".to_string()), "a failure on a gone pane is not tried again every tick");
        assert!(drain(&TOLD).iter().all(|t| !t.contains("verifier of m-1")), "nor told again");
    }

    #[test]
    fn a_verifier_with_no_pid_to_confirm_by_is_left_and_said_once() {
        let (_env, store) = verified("vnopid");
        let mut seats = Fake::at_rest();
        seats.pids.remove("cpd-2");
        pass(&store, &seats);
        assert!(!drain(&DESPAWNED).contains(&"cpd-2".to_string()), "nothing could confirm it, so it is not closed");
        assert_eq!(verifier_ending(&store), Ending::Standing, "and stays standing to be asked again");
        assert_eq!(drain(&TOLD).iter().filter(|t| t.contains("verifier of m-1") && t.contains("left running")).count(), 1);
        pass(&store, &seats);
        assert!(drain(&TOLD).iter().all(|t| !t.contains("verifier of m-1")), "said once, not every tick");
        assert_eq!(log_of(&store, "m-1").matches("the verifier is left running").count(), 1);

        seats.state.insert("cpd-2".into(), State::Gone);
        pass(&store, &seats);
        assert!(drain(&DESPAWNED).contains(&"cpd-2".to_string()), "a seat with nobody left in it has nothing to confirm");
        assert_eq!(verifier_ending(&store), Ending::Ended);
    }

    #[test]
    fn a_seat_with_no_pid_to_confirm_by_is_not_ended() {
        let (_env, store) = verified("nopid");
        let mut seats = Fake::at_rest();
        seats.pids.remove("cpd-1");
        tick(&store, &seats);
        assert!(!member_ended());
    }

    #[test]
    fn a_member_whose_agent_already_exited_is_released_and_recorded() {
        let (_env, store) = verified("gone");
        let mut seats = Fake::at_rest().with("cpd-1", State::Gone);
        seats.pids.remove("cpd-1");
        seats.typed.remove("cpd-1");
        tick(&store, &seats);
        assert!(drain(&DESPAWNED).contains(&"m-1".to_string()), "nobody is left in it to be using it");
        assert!(log_of(&store, "m-1").contains("ended: verification holds at abc1234"));
    }

    pub fn set_list(store: &Store, status: WorklistStatus, agent: &str) {
        let mut w = Worklist::new("run", "run");
        w.set_status(status);
        w.set_groups(&[Group { members: vec!["m-1".into()], agent: agent.into(), ..Group::default() }]);
        store.save_worklist(&w).unwrap();
    }

    /// `wsp-336`: the seventeen panes of 2026-11-02 were members of lists that
    /// had finished, and `wsp-193` read only the lists still open.
    #[test]
    fn a_verified_member_of_a_finished_list_is_ended() {
        let (_env, store) = verified("done-list");
        set_list(&store, WorklistStatus::Done, "claude");
        tick(&store, &Fake::at_rest());
        assert!(member_ended());
        assert!(log_of(&store, "m-1").contains("ended: verification holds at abc1234"));
    }

    #[test]
    fn a_landed_member_in_no_list_with_no_pass_is_ended_once_and_says_why() {
        let (_env, store) = verified("no-list");
        let mut m = store.find_task("m-1").unwrap();
        crate::verification::write(&mut m, &[]);
        store.save_task(&m).unwrap();
        store.save_worklist(&Worklist::new("run", "run")).unwrap();
        let seats = Fake::at_rest();
        tick(&store, &seats);
        assert!(member_ended(), "landed, and nobody owes it a verifier");
        let log = log_of(&store, "m-1");
        assert_eq!(log.matches("ended: landed, no verifier owed, at abc1234").count(), 1, "{log}");
        tick(&store, &seats);
        assert!(!member_ended(), "once");
    }

    #[test]
    fn a_member_of_a_group_wsp_verifies_keeps_its_pane_until_a_verdict() {
        let (_env, store) = verified("owed");
        let mut m = store.find_task("m-1").unwrap();
        crate::verification::write(&mut m, &[]);
        store.save_task(&m).unwrap();
        set_list(&store, WorklistStatus::Running, "claude");
        tick(&store, &Fake::at_rest());
        assert!(!member_ended(), "its verifier has not started, and a blocks verdict is answered from this context");

        set_list(&store, WorklistStatus::Running, "manual");
        tick(&store, &Fake::at_rest());
        assert!(member_ended(), "a group run by hand is owed no verifier");
    }

    #[test]
    fn a_pass_that_does_not_hold_keeps_the_pane_whatever_the_list_says() {
        let (_env, store) = verified("blocked-done");
        set_pass(&store, crate::verification::State::Blocks);
        set_list(&store, WorklistStatus::Done, "claude");
        tick(&store, &Fake::at_rest());
        assert!(!member_ended());
    }

    #[test]
    fn an_unlanded_member_with_no_verifier_owed_is_left() {
        let (_env, store) = verified("unlanded");
        let mut m = Task::new("m-1", "m-1");
        m.set_status(Status::Review);
        store.save_task(&m).unwrap();
        tick(&store, &Fake::at_rest());
        assert!(!member_ended(), "nothing says the trunk has its commits");
    }

    #[test]
    fn a_member_whose_binding_was_reaped_is_found_by_its_claims_agent() {
        let (_env, store) = verified("reaped");
        store.clear_binding("cpd-1");
        store.set_claim("m-1", serde_json::json!({ "agent_id": "a-1" }));
        store.set_agent("a-1", serde_json::json!({ "seat": "cpd-1" }));
        tick(&store, &Fake::at_rest());
        assert!(member_ended());
    }

    /// A staged row `s-1` at `review`, landed, every leg done, handed over by
    /// `cpd-7`, which is bound to nothing now.
    pub fn staged_row(tag: &str) -> (util::Isolated, Store) {
        drain(&DESPAWNED);
        drain(&SAID);
        DESPAWN_FAILS.with(|f| *f.borrow_mut() = None);
        let env = util::isolated(&format!("ending-{tag}"));
        let store = Store::at(env.home(), env.state());
        store.ensure_dirs().unwrap();
        let mut t = Task::new("s-1", "s-1");
        t.set_status(Status::Doing);
        let mut leg = crate::legs::Leg::pending("finish", "land it");
        leg.state = crate::legs::State::Running;
        crate::legs::write(&mut t, &[leg]);
        store.save_task(&t).unwrap();
        store.set_binding("cpd-7", serde_json::json!({ "task_id": "s-1" }));
        handed_to_legs(&store, "s-1", "cpd-7", &store.bindings()["cpd-7"]);
        store.clear_binding("cpd-7");
        (env, store)
    }

    pub fn finish_row(store: &Store) {
        let mut t = store.find_task("s-1").unwrap();
        let mut legs = crate::legs::legs(&t);
        legs[0].state = crate::legs::State::Done;
        crate::legs::write(&mut t, &legs);
        t.set_status(Status::Review);
        crate::log::note(store, &mut t, &format!("{} abc1234", crate::repair::LANDED)).unwrap();
    }

    pub fn seat_ended() -> bool {
        drain(&DESPAWNED).contains(&"cpd-7".to_string())
    }

    pub fn lone() -> Fake {
        let mut f = Fake::default();
        f.state.insert("cpd-7".into(), State::Idle);
        f.typed.insert("cpd-7".into(), false);
        f.pids.insert("cpd-7".into(), vec![701, 702]);
        f
    }

    #[test]
    fn a_leg_run_rows_first_seat_is_ended_after_its_last_leg_and_the_landing() {
        let (_env, store) = staged_row("orig");
        assert!(log_of(&store, "s-1").contains("wsp: seat cpd-7 handed the row to its legs"));
        tick(&store, &lone());
        assert!(!seat_ended(), "a leg is still running");

        finish_row(&store);
        tick(&store, &lone());
        assert!(seat_ended());
        assert_eq!(log_of(&store, "s-1").matches("original seat cpd-7 ended").count(), 1);
        tick(&store, &lone());
        assert!(!seat_ended(), "once");
    }

    #[test]
    fn a_leg_run_row_that_has_not_landed_keeps_its_first_seat() {
        let (_env, store) = staged_row("orig-unlanded");
        finish_row(&store);
        let mut t = store.find_task("s-1").unwrap();
        t.body = t.body.replace(crate::repair::LANDED, "wsp: nothing");
        store.save_task(&t).unwrap();
        tick(&store, &lone());
        assert!(!seat_ended());
    }

    #[test]
    fn a_first_seat_that_is_mid_turn_or_governs_is_left() {
        let (_env, store) = staged_row("orig-left");
        finish_row(&store);
        let mut busy = lone();
        busy.state.insert("cpd-7".into(), State::Working);
        tick(&store, &busy);
        assert!(!seat_ended(), "a turn passes by itself");

        store.set_governor("run", serde_json::json!({ "workspace": "cpd-7", "pane": "cpd-7" }));
        tick(&store, &lone());
        assert!(!seat_ended(), "a governor seat is never ended");
    }

    #[test]
    fn a_first_seat_a_person_typed_to_since_it_handed_over_is_left() {
        let (_env, store) = staged_row("orig-typed");
        finish_row(&store);
        let mut typed = lone();
        typed.typed.insert("cpd-7".into(), true);
        tick(&store, &typed);
        assert!(!seat_ended());
        assert!(log_of(&store, "s-1").contains("original seat cpd-7 is left running"));
    }

    /// `s-1` finished, with a verifier's hold decided `ago` seconds before now.
    fn verified_staged(store: &Store, ago: i64) -> i64 {
        finish_row(store);
        let at = util::epoch_secs() - ago;
        let mut t = store.find_task("s-1").unwrap();
        let mut p = crate::verification::Pass::opened(Some("abc1234".into()), None);
        p.state = crate::verification::State::Holds;
        p.decided = Some(util::iso_at(at));
        crate::verification::write(&mut t, &[p]);
        store.save_task(&t).unwrap();
        at
    }

    /// `wsp-1205`: `wsp-799`'s rule holds for a leg-run row's first seat — one
    /// whose backend cannot say who typed is ended on the next tick.
    #[test]
    fn a_verified_leg_run_rows_first_seat_is_ended_on_the_next_tick() {
        let (_env, store) = staged_row("orig-verified");
        verified_staged(&store, 30);
        let mut seats = lone().with("cpd-7", State::Working);
        seats.typed.remove("cpd-7");
        tick(&store, &seats);
        assert!(!seat_ended(), "a turn in progress holds it");

        let seats = seats.with("cpd-7", State::Idle);
        drain(&SAID);
        tick(&store, &seats);
        assert!(seat_ended());
        let log = log_of(&store, "s-1");
        assert!(log.contains("original seat cpd-7 ended") && log.contains("nobody could say"), "{log}");
        assert!(!log.contains("left running"), "{log}");
    }

    /// `wsp-1205`: and one typed to since the verdict is kept until the time it
    /// names, said once, and ended then.
    #[test]
    fn a_verified_first_seat_typed_to_is_kept_until_a_time_it_names_and_ended_then() {
        let (_env, store) = staged_row("orig-verified-typed");
        let decided = verified_staged(&store, 60);
        let mut seats = lone();
        seats.typed.insert("cpd-7".into(), true);
        drain(&SAID);
        tick(&store, &seats);
        tick(&store, &seats);
        assert!(!seat_ended(), "kept for whoever is using it");
        let until = util::iso_at(decided + VERDICT_KEPT_SECS);
        let said = drain(&SAID);
        let kept: Vec<_> = said.iter().filter(|l| l.contains("is kept")).collect();
        assert_eq!(kept.len(), 1, "said once: {said:?}");
        assert!(kept[0].contains("cpd-7") && kept[0].contains(&format!("until {until}")), "{}", kept[0]);
        assert!(!log_of(&store, "s-1").contains("left running"));

        verified_staged(&store, VERDICT_KEPT_SECS + 60);
        tick(&store, &seats);
        assert!(seat_ended(), "kept until a set time, not for ever");
        let log = log_of(&store, "s-1");
        assert!(log.contains("original seat cpd-7 ended") && log.contains("kept until"), "{log}");
    }

    #[test]
    fn a_first_seat_that_will_not_end_is_recorded_and_not_retried() {
        let (_env, store) = staged_row("orig-fails");
        finish_row(&store);
        let mut seats = lone();
        seats.survives = vec![702];
        tick(&store, &seats);
        tick(&store, &seats);
        let log = log_of(&store, "s-1");
        assert_eq!(log.matches("could not end original seat cpd-7").count(), 1, "{log}");
        assert_eq!(drain(&DESPAWNED).iter().filter(|s| *s == "cpd-7").count(), 1, "tried once");
    }

    #[test]
    fn release_records_the_seat_only_for_a_staged_row_at_doing() {
        let (_env, store) = staged_row("handed");
        let before = log_of(&store, "s-1");
        handed_to_legs(&store, "s-1", "cpd-7", &serde_json::json!({ "leg": "finish" }));
        assert_eq!(log_of(&store, "s-1"), before, "a leg's seat is not the row's first");
        let mut plain = Task::new("p-1", "p-1");
        plain.set_status(Status::Doing);
        store.save_task(&plain).unwrap();
        handed_to_legs(&store, "p-1", "cpd-8", &serde_json::json!({}));
        assert!(!log_of(&store, "p-1").contains("handed the row"), "a row with no legs has no first seat to track");
    }

    #[test]
    fn a_scope_of_one_ps_answers_every_tree_from_the_table_it_took_first() {
        let me = std::process::id();
        let (a, b) = crate::place_super::one_ps(|| {
            let a = crate::place_super::tree_of(me);
            // A child started inside the scope is not in the table the scope holds.
            let mut child = wsp_base::calls::Command::new("sleep").arg("5").spawn().unwrap();
            let b = crate::place_super::tree_of(me);
            let _ = child.kill();
            let _ = child.wait();
            (a, b)
        });
        assert_eq!(a, b, "the second look in the scope is the first one's table");
        let mut child = wsp_base::calls::Command::new("sleep").arg("5").spawn().unwrap();
        let after = crate::place_super::tree_of(me);
        let _ = child.kill();
        let _ = child.wait();
        assert!(after.contains(&child.id()), "outside the scope every look is a fresh ps");
    }

    #[test]
    fn the_process_tree_is_read_with_its_root_even_when_ps_lists_nothing_under_it() {
        let me = std::process::id();
        assert!(crate::place_super::tree_of(me).contains(&me));
    }

    /// The case the pid check exists for, with real processes: the root of a
    /// seat exits, the agent under it does not, and what was read before the
    /// ending still names the survivor — which is now at `ppid=1`.
    #[test]
    fn a_child_that_outlives_its_root_is_still_named_and_still_running() {
        let mut root = wsp_base::calls::Command::new("sh")
            .args(["-c", "sleep 30 & echo $!; wait"])
            .stdout(std::process::Stdio::piped())
            .process_group(0)
            .spawn()
            .unwrap();
        let mut line = String::new();
        std::io::BufRead::read_line(&mut std::io::BufReader::new(root.stdout.take().unwrap()), &mut line).unwrap();
        let child: u32 = line.trim().parse().unwrap();
        let tree = crate::place_super::tree_of(root.id());
        assert!(tree.contains(&root.id()) && tree.contains(&child), "{tree:?} names {child}");

        root.kill().unwrap();
        root.wait().unwrap();
        let after = crate::place_super::tree_of(root.id());
        let running = crate::cycle::seats().running(&tree);
        // By pid, never by pattern — this test's own sleep and nothing else.
        crate::host::Host::signal(&crate::host::LOCAL, &[child], "TERM");
        assert!(after.contains(&child), "still in the group with its parent gone: {after:?}");
        assert_eq!(running, vec![child], "the seat's root is gone and its agent is not");
    }
    pub struct Quiet(Vec<(String, String)>);
    impl Seats for Quiet {
        fn state(&self, _seat: &str) -> Option<crate::place::State> {
            None
        }
        fn census(&self) -> Option<Vec<(String, String)>> {
            Some(self.0.clone())
        }
    }

    /// `wsp-453` where it happened: a check left a server in a row's tree (here
    /// a `sleep`, in a group of its own the way `vite` leaves one), and the row
    /// reached review. The tick's stop ends it; a row still `doing` keeps its
    /// own, and since `wsp-691` a row at review with a seat open does not. The server is a `sleep` under a shell
    /// that stands in the tree; a plain `sleep` started from elsewhere with its
    /// cwd in the tree is not the tree's (`wsp-478`), and `f-4` is that.
    #[test]
    fn a_server_a_check_left_in_a_finished_rows_tree_is_stopped_and_a_working_rows_is_not() {
        let env = util::isolated("check-tree-finished");
        let store = Store::at(env.home(), env.state());
        store.ensure_dirs().unwrap();
        let root = std::env::temp_dir().join(format!("wsp-453-{}-{}", std::process::id(), util::epoch_nanos()));
        // `wsp-369`: the scan finds a row's tree by its name anywhere on the
        // machine, so a suite run beside this one (two seats verifying at once)
        // would stop this run's `f-1` for it. The rows carry this run's pid.
        let tag = std::process::id();
        let row = |id: &str| format!("{id}-{tag}");
        let mut rows = Vec::new();
        for (id, status) in [
            ("f-1", crate::model::Status::Review),
            ("f-2", crate::model::Status::Doing),
            ("f-3", crate::model::Status::Review),
            ("f-4", crate::model::Status::Review),
        ] {
            let mut t = crate::model::Task::new(id, &row(id));
            t.set_status(status);
            store.save_task(&t).unwrap();
            let tree = root.join(crate::cmd_checkout::WORKTREES).join(row(id));
            std::fs::create_dir_all(&tree).unwrap();
            let mut cmd = if id == "f-4" {
                let mut c = wsp_base::calls::Command::new("sleep");
                c.arg("60");
                c
            } else {
                let mut c = wsp_base::calls::Command::new("sh");
                c.args(["-c", "sleep 60; true"]);
                c
            };
            let child = cmd
                .current_dir(&tree)
                .stdin(std::process::Stdio::null())
                .process_group(0)
                .spawn()
                .unwrap();
            rows.push((id, child));
        }
        // `wsp-369`: the shell's `sleep` is the server, the one the tree started;
        // the shell itself stands there by working directory alone and is
        // spared. A shell that has not forked it yet when the scan reads `ps`
        // leaves nothing in f-1 to stop (red under a loaded full suite), so the
        // tick waits for each shell's `sleep`.
        let started = std::time::Instant::now();
        for (id, child) in &rows {
            if *id == "f-4" {
                continue;
            }
            while crate::place_super::tree_of(child.id()).len() < 2 {
                assert!(started.elapsed() < std::time::Duration::from_secs(10), "{id}'s shell never started its sleep");
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        }
        let seated = Quiet(vec![("cpd-9".into(), format!("{} · working", row("f-3")))]);
        let said = stop_finished(&store, &seated, &Default::default());
        let mut ended = Vec::new();
        for (id, child) in rows.iter_mut() {
            // A signalled child of ours is reaped at once; one alive is not.
            std::thread::sleep(std::time::Duration::from_millis(50));
            ended.push((*id, child.try_wait().unwrap().is_some()));
            // The group, for the `sleep` under the shell.
            crate::host::Host::signal_group(&crate::host::LOCAL, child.id(), "KILL");
            let _ = child.kill();
            let _ = child.wait();
        }
        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(ended, vec![("f-1", true), ("f-2", false), ("f-3", true), ("f-4", false)], "said: {said:?}");
        assert!(said.iter().any(|l| l.starts_with(&format!("stopped in finished row {} ", row("f-1")))), "{said:?}");
        assert!(said.iter().any(|l| l.starts_with(&format!("stopped in finished row {} ", row("f-3")))), "{said:?}");
        assert!(said.iter().any(|l| l.starts_with("spared") && l.contains(&format!("row {} ", row("f-4")))), "{said:?}");
        assert!(!said.iter().any(|l| l.contains(&row("f-2"))), "{said:?}");
        assert!(crate::check_tree::left_line(&crate::check_tree::Left { row: "f-1".into(), tree: "/r/.worktrees/f-1".into(), pids: vec![1, 2], spared: vec![] }, 2048).contains("2 processes (2 MB)"));
    }

    /// `wsp-633`: the children of a person's app, a new pid each cycle, were
    /// named and TERMed every cycle for a day. They are spared, and the one
    /// lineage is named once, whatever pids it has by the next cycle.
    #[test]
    fn a_persons_apps_children_in_a_removed_tree_are_named_once_and_never_stopped() {
        let env = util::isolated("check-tree-app-lineage");
        let store = Store::at(env.home(), env.state());
        store.ensure_dirs().unwrap();
        let tree = "/r/.worktrees/app-633";
        let app = "/Users/e/Applications/web-chrome.app/Contents/MacOS/web-chrome";
        let mut said = Vec::new();
        for cycle in 0..4u32 {
            let (app_pid, child, grandchild) = (7000, 7100 + cycle, 7200 + cycle);
            let table = vec![
                (app_pid, 1, app.to_string()),
                (child, app_pid, "/usr/local/bin/helper".to_string()),
                (grandchild, child, "/usr/local/bin/node".to_string()),
            ];
            let lsof = format!("p{app_pid}\nn{tree}\np{child}\nn{tree}/web\np{grandchild}\nn{tree}/web\n");
            let lefts = crate::check_tree::finished_trees(&lsof, &|n| n == "app-633", &[]);
            let found = crate::check_tree::sorted(&lsof, lefts, &table);
            assert!(found.iter().all(|l| l.pids.is_empty()), "cycle {cycle}: nothing is the row's to stop: {found:?}");
            said.extend(say_spared(&store, &found));
        }
        let app_lines: Vec<_> = said.iter().filter(|l| l.contains("descends from an app")).collect();
        assert_eq!(app_lines.len(), 1, "one lineage named once: {said:?}");
        assert_eq!(said.len(), 2, "the app itself once more, by its own pid: {said:?}");
    }


    // ---- `wsp-615`: an accepted exit ends its seat ----------------------------

    /// The run's places, with every seat seen working: what the cap counts.
    pub fn counted_now(store: &Store) -> Vec<String> {
        let r = crate::room::Records::read(store);
        crate::room::working(&r, &|_| crate::room::Look::Working).into_iter().map(|c| c.what).collect()
    }

    /// The three kinds, as their submits leave them: a member claimed on `cpd-1`,
    /// its verifier on `cpd-2` with its verdict (holds) on the pass, and a check
    /// on `cpd-3` standing on the barrier entry of `run`'s group 1, which it
    /// passed. Each idle with a pid, nobody having typed since.
    pub fn three_exits(tag: &str) -> (util::Isolated, Store, Fake) {
        let (env, store) = verified(tag);
        drain(&crate::cycle::tests::KEPT);
        // What the pass's start wrote: the load, kept at its end, and a reading
        // the end replaces with what it reads off the seat.
        let mut m = store.find_task("m-1").unwrap();
        let mut ps = crate::verification::passes(&m);
        ps[0].spent = Some(crate::verification::Spent { ran: "at its start".into(), load1: Some(250), ..Default::default() });
        crate::verification::write(&mut m, &ps);
        store.save_task(&m).unwrap();
        let mut w = store.worklist("run").unwrap();
        let mut groups = w.groups();
        let mut c = crate::barrier::Check::opened(None, None);
        c.pane = Some("cpd-3".into());
        c.state = crate::barrier::State::Passes;
        groups[0].checks = vec![c];
        w.set_groups(&groups);
        store.save_worklist(&w).unwrap();
        let mut f = Fake::at_rest();
        f.state.insert("cpd-3".into(), State::Idle);
        f.typed.insert("cpd-3".into(), false);
        f.pids.insert("cpd-3".into(), vec![303]);
        (env, store, f)
    }

    /// The check entry's ending on group 1.
    pub fn check_ending(store: &Store) -> crate::barrier::Ending {
        store.worklist("run").unwrap().groups()[0].checks[0].ending
    }

    pub fn the_pass(store: &Store) -> crate::verification::Pass {
        crate::verification::passes(&store.find_task("m-1").unwrap()).remove(0)
    }

    /// All three record their exits, as `wsp submit` does, and the repair pass
    /// runs in its order: the verifiers' and checks' own endings, then this
    /// module's tick. Each seat is ended once, by its exit, its tree kept; the
    /// pass and the barrier entry are written ended as their own endings would.
    #[test]
    fn a_member_a_verifier_and_a_check_are_ended_within_one_tick_of_an_accepted_exit_and_the_tree_kept() {
        let (_env, store, f) = three_exits("exit-three");
        assert!(counted_now(&store).contains(&"m-1".to_string()), "seen working at review, the member counted before its exit");
        assert!(exited(&store, "cpd-1", "m-1", "member"));
        assert!(exited(&store, "cpd-2", "m-1", "verifier"));
        assert!(exited(&store, "cpd-3", "run barrier 1", "check"));
        assert!(!counted_now(&store).contains(&"m-1".to_string()), "the cap drops in the submit's own call, before any tick");

        crate::cycle::passes_finished(&store, &f);
        crate::cycle::checks_finished(&store, &f);
        assert!(drain(&DESPAWNED).is_empty(), "the older endings step aside for a seat its exit ends");
        assert!(crate::cycle::end_checks_when_idle(&store, "run", 1).is_empty(), "and go arranges no second ending of the check");

        exits(&store, &f);
        store.clear_claim("m-1"); // as the member's `wsp despawn` does
        tick(&store, &f);
        let ended = drain(&DESPAWNED);
        for one in ["m-1", "cpd-2", "cpd-3"] {
            assert_eq!(ended.iter().filter(|e| *e == one).count(), 1, "{one} ended once: {ended:?}");
        }
        let kept = drain(&crate::cycle::tests::KEPT);
        assert_eq!(kept.len(), 3, "every one with --keep-tree: {kept:?}");
        let p = the_pass(&store);
        assert_eq!(p.ending, Ending::Ended, "the verifier's pass is written ended by its exit's ending");
        let spent = p.spent.clone().expect("a spend on the pass");
        assert!(spent.ran != "at its start" && spent.load1 == Some(250), "its spend written at its end, the start's load kept: {p:?}");
        assert_eq!(check_ending(&store), crate::barrier::Ending::Ended, "the check's entry is marked ended");
        let log = log_of(&store, "m-1");
        assert_eq!(log.matches(EXIT_ENDED).count(), 2, "the member's and its verifier's, once each: {log}");
        assert!(exit_owns(&store).is_empty(), "nothing is left to end");

        pass(&store, &f);
        crate::cycle::checks_finished(&store, &f);
        assert!(drain(&DESPAWNED).is_empty(), "and nothing is ended twice, by either path");
        assert_eq!(the_pass(&store).ending, Ending::Ended);
    }

    /// A verifier or a check whose exit is recorded while its turn is still in
    /// flight is not ended by the older endings either: it waits for its `Stop`.
    #[test]
    fn a_verifier_and_a_check_mid_turn_are_left_for_their_stop_by_every_ending() {
        let (_env, store, f) = three_exits("exit-stop");
        let f = f.with("cpd-2", State::Working).with("cpd-3", State::Working);
        exited(&store, "cpd-2", "m-1", "verifier");
        exited(&store, "cpd-3", "run barrier 1", "check");
        crate::cycle::passes_finished(&store, &f);
        crate::cycle::checks_finished(&store, &f);
        exits(&store, &f);
        assert!(drain(&DESPAWNED).is_empty(), "nothing ends a seat mid-turn");
        assert_eq!(the_pass(&store).ending, Ending::Standing);
        let f = f.with("cpd-2", State::Idle).with("cpd-3", State::Idle);
        assert!(end_exit(&store, &f, "cpd-2").is_some_and(|l| l.starts_with(EXIT_ENDED)), "ended at its Stop");
        assert!(end_exit(&store, &f, "cpd-3").is_some_and(|l| l.starts_with(EXIT_ENDED)), "ended at its Stop");
        assert_eq!(drain(&DESPAWNED), vec!["cpd-2".to_string(), "cpd-3".to_string()]);
        assert_eq!(the_pass(&store).ending, Ending::Ended);
        assert_eq!(check_ending(&store), crate::barrier::Ending::Ended);
    }

    #[test]
    fn a_governor_seat_and_one_typed_to_since_are_not_ended_and_each_is_said_once() {
        let (_env, store, mut f) = three_exits("exit-left");
        store.set_governor("run", serde_json::json!({ "workspace": "cpd-1", "pane": "cpd-1" }));
        f.typed.insert("cpd-2".into(), true);
        exited(&store, "cpd-1", "m-1", "member");
        exited(&store, "cpd-2", "m-1", "verifier");
        exits(&store, &f);
        exits(&store, &f);
        pass(&store, &f);
        assert!(drain(&DESPAWNED).is_empty(), "neither is ended, and the older endings leave them to the person too");
        let log = log_of(&store, "m-1");
        assert_eq!(log.matches("cpd-1 (member): its seat governs run").count(), 1, "{log}");
        assert_eq!(log.matches("cpd-2 (verifier): a turn began at it after the exit").count(), 1, "{log}");
        assert!(!exited_seats(&store).contains("cpd-2"), "a seat left is counted again by what it does");
        f.state.remove("cpd-2");
        f.absent.push("cpd-2".into());
        exits(&store, &f);
        assert!(exit_owns(&store).is_empty(), "and its record goes once the seat has gone");
    }

    /// How many times the check's seat `cpd-3` was ended since last asked —
    /// the fixture's member is the tick's to end too, and not what is asked.
    pub fn checks_ended() -> usize {
        drain(&DESPAWNED).iter().filter(|e| *e == "cpd-3").count()
    }

    /// `compound-react-044`: cpd-102's exit was accepted at the cap, its seat
    /// was "left running", and nothing ended it for 44 min. A check's seat whose
    /// backend cannot say whether anybody typed to it is ended by the next
    /// tick, and `cycle.log` says so.
    #[test]
    fn a_check_seat_accepted_at_the_cap_that_cannot_say_who_typed_is_ended_by_the_next_tick() {
        let (_env, store, mut f) = three_exits("exit-check-untold");
        f.typed.remove("cpd-3");
        assert!(exited(&store, "cpd-3", "run barrier 1", "check"));
        assert!(exited_seats(&store).contains("cpd-3"), "no place under the cap from its submit");
        tick(&store, &f);
        assert_eq!(checks_ended(), 1, "ended by the tick");
        assert_eq!(check_ending(&store), crate::barrier::Ending::Ended);
        assert!(exit_owns(&store).is_empty(), "nothing left on the record to stand behind");
        let log = std::fs::read_to_string(store.state_file("cycle.log")).unwrap_or_default();
        assert!(log.lines().any(|l| l.contains(EXIT_ENDED) && l.contains("(check, cpd-3)")), "{log}");
        assert!(!log.contains("left running"), "{log}");
    }

    /// A check's seat a turn began at after its exit is kept for whoever is
    /// using it until a set time, said in the line, and the first tick past it
    /// ends it — not left until the list closes, as cpd-102 was.
    #[test]
    fn a_check_seat_typed_to_after_its_exit_is_kept_until_a_set_time_and_then_ended_by_the_tick() {
        let (_env, store, mut f) = three_exits("exit-check-typed");
        f.typed.insert("cpd-3".into(), true);
        exited(&store, "cpd-3", "run barrier 1", "check");
        tick(&store, &f);
        assert_eq!(checks_ended(), 0, "kept for whoever is using it");
        let log = || std::fs::read_to_string(store.state_file("cycle.log")).unwrap_or_default();
        assert_eq!(log().matches("so it is kept for whoever is using it until").count(), 1, "{}", log());
        crate::cycle::checks_finished(&store, &f);
        assert!(crate::cycle::end_checks_when_idle(&store, "run", 1).is_empty());
        tick(&store, &f);
        assert_eq!(checks_ended(), 0, "not before its time, by its exit's ending or the older ones");
        assert_eq!(log().matches("so it is kept for whoever is using it until").count(), 1, "said once");

        // Its time comes: the exit was accepted CHECK_KEPT_SECS ago and more.
        let mut all = read_exits(&store);
        let e = all.get_mut("cpd-3").unwrap();
        e["at"] = serde_json::json!(util::epoch_secs() - CHECK_KEPT_SECS - 1);
        e["until"] = serde_json::json!(util::epoch_secs() - 1);
        write_exits(&store, &all);
        let f = f.with("cpd-3", State::Working);
        tick(&store, &f);
        assert_eq!(checks_ended(), 0, "never mid-turn, even past its time");
        let f = f.with("cpd-3", State::Idle);
        tick(&store, &f);
        assert_eq!(checks_ended(), 1, "ended by the first tick past its time");
        assert_eq!(check_ending(&store), crate::barrier::Ending::Ended);
        assert!(exit_owns(&store).is_empty());
        assert!(log().lines().any(|l| l.contains(EXIT_ENDED) && l.contains("(check, cpd-3), kept until")), "{}", log());
    }

    #[test]
    fn a_seat_mid_turn_is_left_for_its_stop_and_counts_for_nothing_meanwhile() {
        let (_env, store, f) = three_exits("exit-turn");
        let f = f.with("cpd-1", State::Working);
        exited(&store, "cpd-1", "m-1", "member");
        assert_eq!(end_exit(&store, &f, "cpd-1"), None, "a turn in flight passes by itself");
        assert!(drain(&DESPAWNED).is_empty());
        assert!(!counted_now(&store).contains(&"m-1".to_string()), "closing, so no place under the cap while it turns");
        let f = f.with("cpd-1", State::Idle);
        assert!(end_exit(&store, &f, "cpd-1").is_some_and(|l| l.starts_with(EXIT_ENDED)), "ended at its Stop");
        assert_eq!(drain(&DESPAWNED), vec!["m-1".to_string()]);
    }

    #[test]
    fn a_seat_whose_pid_outlives_the_despawn_is_said_not_ended_once_and_not_retried() {
        let (_env, store, mut f) = three_exits("exit-survives");
        f.survives = vec![202];
        exited(&store, "cpd-2", "m-1", "verifier");
        exits(&store, &f);
        // The despawn did close the pane, and every backend says so: only pid
        // 202 outlived it, which another despawn would not end (`wsp-092`
        // retries a failed ending only while the seat is still there).
        f.absent.push("cpd-2".into());
        exits(&store, &f);
        crate::cycle::passes_finished(&store, &f);
        assert_eq!(drain(&DESPAWNED), vec!["cpd-2".to_string()], "tried once");
        assert_eq!(log_of(&store, "m-1").matches(EXIT_NOT_ENDED).count(), 1);
        assert!(matches!(the_pass(&store).ending, Ending::Failed(_)), "written on the pass, so its own ending does not retry it");
    }

    /// A seat whose agent ignores the despawn: its pids run until a signal
    /// reaches them (`compound-053`). `dies_to` is the signal that ends them,
    /// `None` for pids nothing ends.
    struct Stubborn {
        alive: std::cell::RefCell<Vec<u32>>,
        sent: std::cell::RefCell<Vec<bool>>,
        dies_to: Option<bool>,
    }

    impl Seats for Stubborn {
        fn state(&self, _seat: &str) -> Option<State> {
            None
        }
        fn running(&self, pids: &[u32]) -> Vec<u32> {
            pids.iter().copied().filter(|p| self.alive.borrow().contains(p)).collect()
        }
        fn signal(&self, _pids: &[u32], hard: bool) {
            self.sent.borrow_mut().push(hard);
            if self.dies_to.is_some_and(|d| d == hard) {
                self.alive.borrow_mut().clear();
            }
        }
    }

    #[test]
    fn pids_the_despawn_left_running_are_termed_then_killed_and_the_seat_ends() {
        let term = Stubborn { alive: vec![7, 8].into(), sent: Default::default(), dies_to: Some(false) };
        assert_eq!(confirm_gone(&term, &[7, 8]), Ok(()));
        assert_eq!(*term.sent.borrow(), vec![false], "TERM was enough, so no KILL");
        let kill = Stubborn { alive: vec![7, 8].into(), sent: Default::default(), dies_to: Some(true) };
        assert_eq!(confirm_gone(&kill, &[7, 8]), Ok(()));
        assert_eq!(*kill.sent.borrow(), vec![false, true], "TERM, then KILL");
        let never = Stubborn { alive: vec![7].into(), sent: Default::default(), dies_to: None };
        assert!(confirm_gone(&never, &[7]).is_err_and(|e| e.contains("pid 7 is still running")), "said only once both were tried");
        let gone = Stubborn { alive: Vec::new().into(), sent: Default::default(), dies_to: None };
        assert_eq!(confirm_gone(&gone, &[7]), Ok(()));
        assert!(gone.sent.borrow().is_empty(), "nothing signalled that was not running");
    }

    /// A seat every backend reports gone, or whose pass something else already
    /// ended, is said once and forgotten — not read again every tick.
    #[test]
    fn a_seat_already_gone_or_already_ended_is_said_and_forgotten() {
        let (_env, store, mut f) = three_exits("exit-gone");
        f.state.remove("cpd-1");
        f.absent.push("cpd-1".into());
        exited(&store, "cpd-1", "m-1", "member");
        exited(&store, "cpd-2", "m-1", "verifier");
        crate::cycle::end_passes(&store, &f, "m-1", |_| true);
        let _ = drain(&DESPAWNED);
        exits(&store, &f);
        assert!(drain(&DESPAWNED).is_empty(), "neither is ended again");
        assert!(exit_owns(&store).is_empty(), "both records go");
        assert_eq!(log_of(&store, "m-1").matches(EXIT_GONE).count(), 2, "each said once");
        exits(&store, &f);
        assert_eq!(log_of(&store, "m-1").matches(EXIT_GONE).count(), 2);
    }

    /// **`wsp-152`: on Linux, a verifier seat is still ended after an install
    /// replaced the wsp the daemon is running.** The daemon ends a seat by
    /// running `wsp despawn` again at its own path. Linux names a replaced
    /// binary `<path> (deleted)`, and spawning that name failed with "No such
    /// file or directory (os error 2)" for cpd-10, cpd-14 and cpd-15 every tick
    /// on the Linux host 2026-11-19. Here a real process loses its binary to an
    /// "install", the name its `/proc/<pid>/exe` gives is shown to fail as it
    /// did, and [`util::on_disk`] gives the path that runs the new binary, as
    /// `cycle::despawn_seat_keeping` runs it (cwd `/`).
    #[cfg(target_os = "linux")]
    #[test]
    fn a_seat_is_ended_by_the_wsp_on_disk_after_an_install_replaced_the_running_one() {
        use std::process::{Command, Stdio};
        let dir = std::env::temp_dir().join(format!("wsp-152-{}-{}", std::process::id(), util::epoch_nanos()));
        std::fs::create_dir_all(&dir).unwrap();
        let bin = dir.join("sleep");
        // Copied by a child, never written by this process (ETXTBSY: see
        // `wsp_testkit::script`).
        let cp = Command::new("sh").arg("-c").arg("cp -L \"$(command -v sleep)\" \"$1\"").arg("sh").arg(&bin).status().unwrap();
        assert!(cp.success(), "copying sleep to {}", bin.display());
        let mut running = Command::new(&bin).arg("60").stdin(Stdio::null()).spawn().unwrap();

        // The install: the binary that is running is unlinked and a new one
        // takes its path.
        std::fs::remove_file(&bin).unwrap();
        wsp_testkit::script(&bin, "#!/bin/sh\necho \"ended $*\"\n");
        let linked = std::fs::read_link(format!("/proc/{}/exe", running.id()));
        let _ = running.kill();
        let _ = running.wait();
        let linked = linked.unwrap();
        assert!(linked.to_string_lossy().ends_with(" (deleted)"), "Linux names the replaced binary so: {}", linked.display());
        let before = Command::new(&linked).current_dir("/").stdin(Stdio::null()).output().unwrap_err();
        assert_eq!(before.kind(), std::io::ErrorKind::NotFound, "the name that failed each tick: {before}");

        let exe = util::on_disk(&linked);
        assert_eq!(exe, bin);
        let out = Command::new(&exe).args(["despawn", "--pane", "cpd-10"]).current_dir("/").stdin(Stdio::null()).output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        assert_eq!(String::from_utf8_lossy(&out.stdout), "ended despawn --pane cpd-10\n");
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ---- `wsp-691`: what a member leaves running in its tree is stopped -------

    /// A `yes` started in `tree` in the background by a shell that then exits:
    /// orphaned, its parent pid 1 as wsp-693's eight burners were (or, on
    /// Linux, the subreaper that adopted it: `check_tree::orphaned`).
    pub fn orphaned_yes(tree: &std::path::Path) -> u32 {
        let out = wsp_base::calls::Command::new("sh")
            .args(["-c", "yes >/dev/null 2>&1 </dev/null & echo $!"])
            .current_dir(tree)
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap();
        let pid: u32 = String::from_utf8_lossy(&out.stdout).trim().parse().unwrap();
        for _ in 0..100 {
            let table = crate::check_tree::exes();
            let ppid = table.iter().find(|(p, _, _)| *p == pid).map(|r| r.1);
            if ppid.is_some_and(|pp| crate::check_tree::orphaned(pp, &table)) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        pid
    }

    /// The seat's agent: a shell standing in `tree` with a `sleep` under it,
    /// its one direct child.
    pub fn agent_in(tree: &std::path::Path) -> wsp_base::calls::Child {
        wsp_base::calls::Command::new("sh")
            .args(["-c", "sleep 60; true"])
            .current_dir(tree)
            .stdin(std::process::Stdio::null())
            .spawn()
            .unwrap()
    }

    /// Copy a system binary to run under another name. macOS kills a copied
    /// system binary at once (its signature names the old path), so on macOS
    /// the copy is signed ad hoc.
    fn copy_signed(from: &str, to: &std::path::Path) {
        std::fs::copy(from, to).unwrap();
        if cfg!(target_os = "macos") {
            let signed = std::process::Command::new("codesign").args(["-s", "-", "-f"]).arg(to).output().unwrap();
            assert!(signed.status.success(), "codesign: {}", String::from_utf8_lossy(&signed.stderr));
        }
    }

    /// The pids under `parent`, read now.
    pub fn children_of(parent: u32) -> Vec<u32> {
        crate::check_tree::exes().into_iter().filter(|(_, pp, _)| *pp == parent).map(|r| r.0).collect()
    }

    pub fn alive(pids: &[u32]) -> Vec<u32> {
        let mut a: Vec<u32> = crate::host::Host::alive(&crate::host::LOCAL, pids).into_iter().collect();
        a.sort();
        a
    }

    /// A tree of the test's own, `.worktrees/<row>` under a fresh root.
    pub fn own_tree(row: &str) -> (std::path::PathBuf, std::path::PathBuf) {
        let root = std::env::temp_dir().join(format!("wsp-691-{}-{}", std::process::id(), util::epoch_nanos()));
        let tree = root.join(crate::cmd_checkout::WORKTREES).join(row);
        std::fs::create_dir_all(&tree).unwrap();
        (root, tree)
    }

    /// `wsp-691` where it happened: a member at review with its seat still
    /// open (waiting for its verifier) and an orphaned `yes` in its tree. The
    /// tick stops the `yes`; the open seat's own running agent, and what it
    /// started directly, are never stopped.
    #[test]
    fn a_member_at_review_with_an_open_seat_has_its_orphaned_yes_stopped_on_the_tick_and_its_agent_kept() {
        let env = util::isolated("ending-691-tick");
        let store = Store::at(env.home(), env.state());
        store.ensure_dirs().unwrap();
        let row = "y-691t";
        let mut t = Task::new(row, row);
        t.set_status(Status::Review);
        store.save_task(&t).unwrap();
        store.set_binding("cpd-1", serde_json::json!({ "task_id": row }));
        let (root, tree) = own_tree(row);
        let mut agent = agent_in(&tree);
        let yes = orphaned_yes(&tree);
        let mut kid = Vec::new();
        for _ in 0..100 {
            kid = children_of(agent.id());
            if !kid.is_empty() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let mut f = Fake::default();
        f.state.insert("cpd-1".into(), State::Idle);
        f.typed.insert("cpd-1".into(), false);
        f.pids.insert("cpd-1".into(), vec![agent.id()]);
        f.census = Some(vec![("cpd-1".into(), format!("{row} · working"))]);
        SCANS.with(|c| c.set(true));
        tick(&store, &f);
        SCANS.with(|c| c.set(false));
        std::thread::sleep(std::time::Duration::from_millis(100));
        let (yes_alive, agent_alive) = (alive(&[yes]), agent.try_wait().unwrap().is_none());
        let kid_alive = alive(&kid);
        crate::host::Host::signal(&crate::host::LOCAL, &[yes], "KILL");
        crate::host::Host::signal(&crate::host::LOCAL, &kid, "KILL");
        let _ = agent.kill();
        let _ = agent.wait();
        let _ = std::fs::remove_dir_all(&root);
        assert!(yes_alive.is_empty(), "the orphaned yes {yes} was stopped");
        assert!(agent_alive, "the open seat's agent is never stopped");
        assert_eq!(kid_alive.len(), kid.len(), "nor what the agent started directly: {kid:?}");
        let log = log_of(&store, row);
        assert!(log.contains(&format!("{yes} `")) && log.contains("stopped in finished row y-691t"), "{log}");
    }

    /// `wsp-691` at submit: everything standing in the row's tree goes but the
    /// caller's chain — the seat's agent and the command it runs, here the
    /// shell and the `sleep` under it — and an orphan stood beside them goes.
    #[test]
    fn the_submit_sweep_stops_an_orphan_in_the_tree_and_spares_the_callers_chain() {
        let env = util::isolated("ending-691-submit");
        let store = Store::at(env.home(), env.state());
        store.ensure_dirs().unwrap();
        let row = "y-691s";
        let mut t = Task::new(row, row);
        t.set_status(Status::Review);
        store.save_task(&t).unwrap();
        let (root, tree) = own_tree(row);
        let mut agent = agent_in(&tree);
        let yes = orphaned_yes(&tree);
        let mut chain = Vec::new();
        for _ in 0..100 {
            chain = children_of(agent.id());
            if !chain.is_empty() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        chain.push(agent.id());
        let keep = crate::check_tree::kept_at_submit(&[agent.id()], &chain, &crate::check_tree::exes());
        let said = stop_tree(&store, &format!("{row} submitted"), &|| crate::check_tree::left_kept(row, &tree, &keep));
        std::thread::sleep(std::time::Duration::from_millis(100));
        let (yes_alive, chain_alive) = (alive(&[yes]), alive(&chain));
        crate::host::Host::signal(&crate::host::LOCAL, &[yes], "KILL");
        crate::host::Host::signal(&crate::host::LOCAL, &chain, "KILL");
        let _ = agent.kill();
        let _ = agent.wait();
        let _ = std::fs::remove_dir_all(&root);
        assert!(yes_alive.is_empty(), "the orphan went: {said:?}");
        let mut want = chain.clone();
        want.sort();
        assert_eq!(chain_alive, want, "the caller's chain stands: {said:?}");
        assert!(said.iter().any(|l| l.starts_with("y-691s submitted: stopped what row y-691s left") && l.contains(&format!("TERM {yes}"))), "{said:?}");
        assert!(log_of(&store, row).contains(&format!("{yes} `")), "the pid and its command, on the row");
    }

    /// `wsp-426`: a `wsp check` run from outside a member's tree (a stand-in,
    /// a `wsp` script in a directory of the test's own) with its `cargo`
    /// standing in the tree. The review tick fires while the member's seat
    /// waits: the check's cargo survives, and an orphaned `yes` in the same
    /// tree is still stopped.
    #[test]
    fn a_wsp_check_run_from_outside_the_tree_keeps_its_cargo_through_the_review_sweep() {
        use std::os::unix::fs::PermissionsExt as _;
        let env = util::isolated("ending-426-check");
        let store = Store::at(env.home(), env.state());
        store.ensure_dirs().unwrap();
        let row = format!("y-426-{}", std::process::id());
        let mut t = Task::new(&row, &row);
        t.set_status(Status::Review);
        store.save_task(&t).unwrap();
        store.set_binding("cpd-1", serde_json::json!({ "task_id": row }));
        let (root, tree) = own_tree(&row);
        let bin = root.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let script = |name: &str, body: &str| {
            let path = bin.join(name);
            std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
            path
        };
        // The cargo is a `sleep` under that name, so `ps` names it `cargo` as it
        // named wsp-307's, a dev tool the sweep stops by name.
        let sleep = ["/bin/sleep", "/usr/bin/sleep"].into_iter().find(|p| std::path::Path::new(p).exists()).unwrap();
        let cargo = bin.join("cargo");
        copy_signed(sleep, &cargo);
        let wsp = script("wsp", "(cd \"$3\" && exec \"$4\" 60) &\nwait");
        let mut check = wsp_base::calls::Command::new(&wsp)
            .args(["check", &row, &tree.display().to_string(), &cargo.display().to_string()])
            .current_dir(&bin)
            .stdin(std::process::Stdio::null())
            .process_group(0)
            .spawn()
            .unwrap();
        // The check's cargo, started in the tree, before the tick.
        let is_cargo = |p: u32| crate::check_tree::exes().iter().any(|(q, _, exe)| *q == p && exe.ends_with("cargo"));
        let mut ran = Vec::new();
        for _ in 0..250 {
            ran = children_of(check.id());
            if ran.len() == 1 && is_cargo(ran[0]) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(ran.len() == 1 && is_cargo(ran[0]), "the stand-in check never started its cargo: {ran:?}");
        let yes = orphaned_yes(&tree);
        let mut f = Fake::default();
        f.state.insert("cpd-1".into(), State::Idle);
        f.typed.insert("cpd-1".into(), false);
        f.pids.insert("cpd-1".into(), Vec::new());
        f.census = Some(vec![("cpd-1".into(), format!("{row} · working"))]);
        SCANS.with(|c| c.set(true));
        tick(&store, &f);
        SCANS.with(|c| c.set(false));
        std::thread::sleep(std::time::Duration::from_millis(100));
        let (yes_alive, ran_alive, check_alive) = (alive(&[yes]), alive(&ran), check.try_wait().unwrap().is_none());
        crate::host::Host::signal(&crate::host::LOCAL, &[yes], "KILL");
        crate::host::Host::signal_group(&crate::host::LOCAL, check.id(), "KILL");
        let _ = check.kill();
        let _ = check.wait();
        let _ = std::fs::remove_dir_all(&root);
        let log = log_of(&store, &row);
        // wsp-833: while this row's check runs, the sweep stops nothing in its tree, the orphaned yes included.
        assert_eq!(yes_alive, vec![yes], "the orphaned yes {yes} is left alone while the check runs: {log}");
        let mut want = ran.clone();
        want.sort();
        assert_eq!(ran_alive, want, "the check's cargo survives the sweep: {log}");
        assert!(check_alive, "and the check itself");
    }

    /// `wsp-453` where it happened: compound-react-061's member seat had
    /// ended and its verifier, spawned with `--verify` on the row, drove the
    /// app live from its tree; the review tick TERMed `npm exec vite` and all
    /// under it. Here the member's seat is gone (no binding, no claim), the
    /// verifier's is known by its standing pass, its record lists only its
    /// agent (a shell standing in the tree), and the agent's tool shell runs
    /// an `npm` (a
    /// `sleep` under that name, a dev tool the sweep stops by name). The tick
    /// fires: the npm and its shell survive, and an orphaned `yes` in the same
    /// tree is stopped.
    #[test]
    fn a_verifiers_own_live_drive_survives_the_review_sweep_and_an_orphan_beside_it_does_not() {
        let env = util::isolated("ending-453-verify");
        let store = Store::at(env.home(), env.state());
        store.ensure_dirs().unwrap();
        let row = format!("y-453-{}", std::process::id());
        let mut t = Task::new(&row, &row);
        t.set_status(Status::Review);
        let mut p = crate::verification::Pass::opened(Some("abc1234".into()), None);
        p.at = "2026-11-23T11:48:53Z".into();
        p.pane = Some("cpd-2".into());
        p.state = crate::verification::State::Running;
        crate::verification::write(&mut t, &[p]);
        store.save_task(&t).unwrap();
        let (root, tree) = own_tree(&row);
        let bin = root.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let sleep = ["/bin/sleep", "/usr/bin/sleep"].into_iter().find(|p| std::path::Path::new(p).exists()).unwrap();
        let npm = bin.join("npm");
        copy_signed(sleep, &npm);
        // The verifier's agent, its tool shell, and the npm that shell runs.
        let mut agent = wsp_base::calls::Command::new("sh")
            .args(["-c", "sh -c \"$0 60; true\"; true", &npm.display().to_string()])
            .current_dir(&tree)
            .stdin(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let is_npm = |p: u32| crate::check_tree::exes().iter().any(|(q, _, exe)| *q == p && exe.ends_with("npm"));
        let (mut shell, mut drive) = (Vec::new(), Vec::new());
        for _ in 0..250 {
            shell = children_of(agent.id());
            drive = shell.iter().flat_map(|s| children_of(*s)).collect();
            if drive.len() == 1 && is_npm(drive[0]) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(drive.len() == 1 && is_npm(drive[0]), "the verifier never started its npm: {shell:?} {drive:?}");
        let yes = orphaned_yes(&tree);
        let mut f = Fake::default();
        f.state.insert("cpd-2".into(), State::Idle);
        f.typed.insert("cpd-2".into(), false);
        f.pids.insert("cpd-2".into(), vec![agent.id()]);
        f.census = Some(vec![("cpd-2".into(), format!("{row} · verifying"))]);
        SCANS.with(|c| c.set(true));
        tick(&store, &f);
        SCANS.with(|c| c.set(false));
        std::thread::sleep(std::time::Duration::from_millis(100));
        let (yes_alive, drive_alive, shell_alive) = (alive(&[yes]), alive(&drive), alive(&shell));
        let agent_alive = agent.try_wait().unwrap().is_none();
        crate::host::Host::signal(&crate::host::LOCAL, &[yes], "KILL");
        crate::host::Host::signal(&crate::host::LOCAL, &drive, "KILL");
        crate::host::Host::signal(&crate::host::LOCAL, &shell, "KILL");
        let _ = agent.kill();
        let _ = agent.wait();
        let _ = std::fs::remove_dir_all(&root);
        let log = log_of(&store, &row);
        assert!(yes_alive.is_empty(), "the orphaned yes {yes} was stopped: {log}");
        assert_eq!(drive_alive, drive, "the verifier's npm survives the sweep: {log}");
        assert_eq!(shell_alive.len(), shell.len(), "and the shell it runs under: {log}");
        assert!(agent_alive, "and the verifier's agent");
        assert!(log.contains(&format!("{yes} `")) && !log.contains(&format!("{} `", drive[0])), "{log}");
    }

    /// compound-react-132 (2026-11-27): the row stood at review while its
    /// member's seat was alive and working on the send-back, and the sweep
    /// TERMed the member's own `node scripts/check.mjs` seven times: a dev
    /// tool two levels below the agent (its tool shell, then the check).
    /// What descends from a live member's agent is the member's, not a
    /// leftover; an orphaned `yes` beside it is still stopped, and the same
    /// row with its seat gone has the check's leftover stopped as ever.
    #[test]
    fn a_live_members_own_check_in_its_review_tree_survives_the_sweep_and_an_orphan_beside_it_does_not() {
        let env = util::isolated("ending-1054-member");
        let store = Store::at(env.home(), env.state());
        store.ensure_dirs().unwrap();
        let row = format!("y-132-{}", std::process::id());
        let mut t = Task::new(&row, &row);
        t.set_status(Status::Review);
        store.save_task(&t).unwrap();
        store.set_binding("cpd-1", serde_json::json!({ "task_id": row }));
        let (root, tree) = own_tree(&row);
        let bin = root.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let sleep = ["/bin/sleep", "/usr/bin/sleep"].into_iter().find(|p| std::path::Path::new(p).exists()).unwrap();
        let node = bin.join("node");
        copy_signed(sleep, &node);
        // The member's agent, its tool shell, and the `node` that shell runs.
        let mut agent = wsp_base::calls::Command::new("sh")
            .args(["-c", "sh -c \"$0 60; true\"; true", &node.display().to_string()])
            .current_dir(&tree)
            .stdin(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let is_node = |p: u32| crate::check_tree::exes().iter().any(|(q, _, exe)| *q == p && exe.ends_with("node"));
        let (mut shell, mut check) = (Vec::new(), Vec::new());
        for _ in 0..250 {
            shell = children_of(agent.id());
            check = shell.iter().flat_map(|s| children_of(*s)).collect();
            if check.len() == 1 && is_node(check[0]) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(check.len() == 1 && is_node(check[0]), "the member never started its node: {shell:?} {check:?}");
        let yes = orphaned_yes(&tree);
        let mut f = Fake::default();
        f.state.insert("cpd-1".into(), State::Idle);
        f.typed.insert("cpd-1".into(), false);
        f.pids.insert("cpd-1".into(), vec![agent.id()]);
        f.census = Some(vec![("cpd-1".into(), format!("{row} · working"))]);
        SCANS.with(|c| c.set(true));
        tick(&store, &f);
        SCANS.with(|c| c.set(false));
        std::thread::sleep(std::time::Duration::from_millis(100));
        let (yes_alive, check_alive, shell_alive) = (alive(&[yes]), alive(&check), alive(&shell));
        let agent_alive = agent.try_wait().unwrap().is_none();
        let log = log_of(&store, &row);
        // The same row, its seat gone: what the agent left is the tree's to stop.
        let mut gone = Fake::default();
        gone.census = Some(Vec::new());
        let said = stop_finished(&store, &gone, &Default::default());
        std::thread::sleep(std::time::Duration::from_millis(100));
        let check_after = alive(&check);
        crate::host::Host::signal(&crate::host::LOCAL, &[yes], "KILL");
        crate::host::Host::signal(&crate::host::LOCAL, &check, "KILL");
        crate::host::Host::signal(&crate::host::LOCAL, &shell, "KILL");
        let _ = agent.kill();
        let _ = agent.wait();
        let _ = std::fs::remove_dir_all(&root);
        assert!(yes_alive.is_empty(), "the orphaned yes {yes} was stopped: {log}");
        assert_eq!(check_alive, check, "the live member's own check survives the sweep: {log}");
        assert_eq!(shell_alive.len(), shell.len(), "and the shell it runs under: {log}");
        assert!(agent_alive, "and the member's agent");
        assert!(!log.contains(&format!("{} `", check[0])), "{log}");
        assert!(check_after.is_empty(), "with no live seat the leftover is stopped as today: {said:?} {log}");
    }

    /// `wsp-453` as 061 really ran: the verifier's drive was started by
    /// `probe/dev.sh` as `nohup npx vite … &`, the shell exited at once, and
    /// `npm exec vite` was adopted by `systemd --user`, so it descends from no
    /// seat. What still says whose it is is the environment it kept:
    /// `WSP_SEAT_ID` of the verifier's seat. Here the verifier (known by its
    /// standing pass, its record listing only its agent) detaches an `npm` the
    /// same way. The ended member's seat id is on another detached `npm`, and
    /// a `yes` carries none. The tick fires: the verifier's npm survives, and
    /// the other two are stopped.
    #[test]
    fn a_verifiers_detached_drive_survives_the_review_sweep_by_its_seat_id_and_the_members_does_not() {
        let env = util::isolated("ending-453-detached");
        let store = Store::at(env.home(), env.state());
        store.ensure_dirs().unwrap();
        let row = format!("y-453d-{}", std::process::id());
        let mut t = Task::new(&row, &row);
        t.set_status(Status::Review);
        let mut p = crate::verification::Pass::opened(Some("abc1234".into()), None);
        p.at = "2026-11-23T11:48:53Z".into();
        p.pane = Some("cpd-474".into());
        p.state = crate::verification::State::Running;
        crate::verification::write(&mut t, &[p]);
        store.save_task(&t).unwrap();
        let (root, tree) = own_tree(&row);
        let bin = root.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let sleep = ["/bin/sleep", "/usr/bin/sleep"].into_iter().find(|p| std::path::Path::new(p).exists()).unwrap();
        let npm = bin.join("npm");
        copy_signed(sleep, &npm);
        let mut agent = agent_in(&tree);
        // `nohup npm 60 &` from a shell that exits at once, as `probe/dev.sh`.
        let detached = |seat: &str| -> u32 {
            let out = wsp_base::calls::Command::new("sh")
                .args(["-c", "nohup \"$0\" 60 >/dev/null 2>&1 </dev/null & echo $!", &npm.display().to_string()])
                .env(crate::base::seat::SEAT_ENV, seat)
                .current_dir(&tree)
                .stdin(std::process::Stdio::null())
                .output()
                .unwrap();
            String::from_utf8_lossy(&out.stdout).trim().parse().unwrap()
        };
        let drive = detached("cpd-474");
        let members = detached("cpd-473");
        let is_npm = |p: u32| crate::check_tree::exes().iter().any(|(q, _, exe)| *q == p && exe.ends_with("npm"));
        for _ in 0..250 {
            if is_npm(drive) && is_npm(members) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(is_npm(drive) && is_npm(members), "the detached npms never ran: {drive} {members}");
        let table = crate::check_tree::exes();
        let ppid = table.iter().find(|(p, _, _)| *p == drive).map(|r| r.1).unwrap();
        assert!(!crate::check_tree::descendants(&[agent.id()], &table).contains(&drive), "detached from the seat ({ppid})");
        let yes = wsp_base::calls::Command::new("sh")
            .args(["-c", "yes >/dev/null 2>&1 </dev/null & echo $!"])
            .env_remove(crate::base::seat::SEAT_ENV)
            .current_dir(&tree)
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap();
        let yes: u32 = String::from_utf8_lossy(&yes.stdout).trim().parse().unwrap();
        let mut f = Fake::default();
        f.state.insert("cpd-474".into(), State::Idle);
        f.typed.insert("cpd-474".into(), false);
        f.pids.insert("cpd-474".into(), vec![agent.id()]);
        f.census = Some(vec![("cpd-474".into(), format!("{row} · verifying"))]);
        SCANS.with(|c| c.set(true));
        tick(&store, &f);
        SCANS.with(|c| c.set(false));
        std::thread::sleep(std::time::Duration::from_millis(100));
        let (drive_alive, members_alive, yes_alive) = (alive(&[drive]), alive(&[members]), alive(&[yes]));
        crate::host::Host::signal(&crate::host::LOCAL, &[drive, members, yes], "KILL");
        crate::host::Host::signal(&crate::host::LOCAL, &children_of(agent.id()), "KILL");
        let _ = agent.kill();
        let _ = agent.wait();
        let _ = std::fs::remove_dir_all(&root);
        let log = log_of(&store, &row);
        assert_eq!(drive_alive, vec![drive], "the verifier's detached npm survives the sweep: {log}");
        assert!(members_alive.is_empty(), "the ended member's detached npm {members} was stopped: {log}");
        assert!(yes_alive.is_empty(), "the orphaned yes {yes} was stopped: {log}");
        assert!(!log.contains(&format!("{drive} `")), "{log}");
    }

    /// `wsp-444`: under `WSP_JOBS=inproc` the daemon runs a ready row's check
    /// in its own process, each step a job on `wsp-host`'s runner: no `wsp
    /// check` and no manager job above the step's `npm`, which stands in the
    /// row's tree. The review tick fires while the step runs: the `npm`
    /// survives (compound-react-036's was TERMed, exit 143), and an orphaned
    /// `yes` in the same tree is still stopped.
    #[test]
    fn a_check_step_run_in_process_under_wsp_jobs_inproc_keeps_its_npm_through_the_review_sweep() {
        let env = util::isolated("ending-444-inproc");
        let store = Store::at(env.home(), env.state());
        store.ensure_dirs().unwrap();
        let row = format!("y-444-{}", std::process::id());
        let mut t = Task::new(&row, &row);
        t.set_status(Status::Review);
        store.save_task(&t).unwrap();
        store.set_binding("cpd-1", serde_json::json!({ "task_id": row }));
        let (root, tree) = own_tree(&row);
        let bin = root.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        // The npm is a `sleep` under that name, outside the tree, so `ps`
        // names it `npm`: what descends from a process standing in the tree.
        let sleep = ["/bin/sleep", "/usr/bin/sleep"].into_iter().find(|p| std::path::Path::new(p).exists()).unwrap();
        let npm = bin.join("npm");
        copy_signed(sleep, &npm);
        std::env::set_var(crate::host_tcp::JOBS_ENV, "inproc");
        let runner = crate::check::Runner::chosen(&store, crate::check::Whose::Row(&row), crate::check::TreeKind::Check, &tree, None);
        std::env::remove_var(crate::host_tcp::JOBS_ENV);
        let runner = runner.unwrap();
        assert!(matches!(runner, crate::check::Runner::Inproc), "WSP_JOBS=inproc runs the check in this process");
        let step = crate::check::Step {
            name: "web-chrome check".into(),
            command: format!("{} 30", npm.display()),
            limit: std::time::Duration::from_secs(60),
            of: crate::check::Of::Project,
            on: Vec::new(),
            barrier: false,
            end: false,
        };
        let log = root.join("step.log");
        let ran = {
            let (tree, log) = (tree.clone(), log.clone());
            std::thread::spawn(move || crate::check::run_step(&tree, &step, &log, &crate::check::Runner::Inproc))
        };
        // The step's npm, started in the tree under this process, before the tick.
        let me = std::process::id();
        let npms = || -> Vec<u32> {
            let table = crate::check_tree::exes();
            let under_me = |mut p: u32| {
                for _ in 0..table.len() {
                    match table.iter().find(|(q, _, _)| *q == p) {
                        Some(&(_, up, _)) if up == me => return true,
                        Some(&(_, up, _)) => p = up,
                        None => return false,
                    }
                }
                false
            };
            table.iter().filter(|(p, _, exe)| exe.ends_with("/npm") && under_me(*p)).map(|r| r.0).collect()
        };
        let mut found = Vec::new();
        for _ in 0..250 {
            found = npms();
            if found.len() == 1 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert_eq!(found.len(), 1, "the in-process step never started its npm: {found:?}");
        let yes = orphaned_yes(&tree);
        let mut f = Fake::default();
        f.state.insert("cpd-1".into(), State::Idle);
        f.typed.insert("cpd-1".into(), false);
        f.pids.insert("cpd-1".into(), Vec::new());
        f.census = Some(vec![("cpd-1".into(), format!("{row} · working"))]);
        SCANS.with(|c| c.set(true));
        tick(&store, &f);
        SCANS.with(|c| c.set(false));
        std::thread::sleep(std::time::Duration::from_millis(100));
        let (yes_alive, npm_alive) = (alive(&[yes]), alive(&found));
        crate::host::Host::signal(&crate::host::LOCAL, &[yes], "KILL");
        crate::host::Host::signal(&crate::host::LOCAL, &found, "KILL");
        let done = ran.join().unwrap().done;
        let _ = std::fs::remove_dir_all(&root);
        let log = log_of(&store, &row);
        // wsp-833: while this row's check runs, the sweep stops nothing in its tree, the orphaned yes included.
        assert_eq!(yes_alive, vec![yes], "the orphaned yes {yes} is left alone while the check runs: {log}");
        assert_eq!(npm_alive, found, "the in-process check's npm survives the sweep: {log}");
        assert!(!log.contains("npm"), "and is not named as stopped: {log}");
        assert_ne!(done, crate::check::Done::Passed, "the step ended by this test's KILL");
    }

    /// `wsp-444` where it happened: compound-react-058's `wsp submit` started
    /// a `wsp check`, whose `web-chrome check` step a manager ran as a job:
    /// the step's `npm run check` stood in the row's tree under the job's
    /// wrapper, under `wsp-manager`, not under the `wsp check`; and the daemon
    /// (`WSP_JOBS=inproc`) asks no manager's job table, so the sweep at review
    /// TERMed it (exit 143). Here the manager is a shell under that name
    /// outside the tree, with no job table to ask: the step's `npm` survives
    /// the review tick and is not named, while a plain `npm` the same manager
    /// runs in the tree with no job's wrapper, and an orphaned `yes`, are
    /// still stopped.
    #[test]
    fn a_check_step_a_manager_runs_keeps_its_npm_through_the_review_sweep_with_no_job_table() {
        let env = util::isolated("ending-444-manager");
        let store = Store::at(env.home(), env.state());
        store.ensure_dirs().unwrap();
        let row = format!("y-444m-{}", std::process::id());
        let mut t = Task::new(&row, &row);
        t.set_status(Status::Review);
        store.save_task(&t).unwrap();
        store.set_binding("cpd-1", serde_json::json!({ "task_id": row }));
        let (root, tree) = own_tree(&row);
        let bin = root.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let find = |names: &[&str]| names.iter().find(|p| std::path::Path::new(p).exists()).map(|p| p.to_string()).unwrap();
        // `ps` names each by the file it runs: an `npm` that is a `sleep`, a
        // `wsp-manager` that is a shell, both outside the tree.
        let npm = bin.join("npm");
        copy_signed(&find(&["/bin/sleep", "/usr/bin/sleep"]), &npm);
        let manager = bin.join("wsp-manager");
        copy_signed(&find(&["/bin/sh", "/usr/bin/sh"]), &manager);
        let exit = root.join("exec").join("jobs").join(format!("{row}+0+check%3Aweb-chrome_check@1.2.3.exit"));
        // `wsp-host`'s wrapper, word for word, as the manager starts it.
        let wrapper = "e=$1; shift\n\"$@\"\ns=$?\n{ echo \"exit $s\"; times; } > \"$e.tmp\" 2>/dev/null && mv -f \"$e.tmp\" \"$e\"\nkill -KILL 0";
        let script = format!(
            "cd '{tree}' && {{ sh -c \"$W\" sh '{exit}' '{npm}' 30 & '{npm}' 31 & }} ; wait",
            tree = tree.display(),
            exit = exit.display(),
            npm = npm.display()
        );
        // In a group of its own, as `wsp-host` starts a job: the wrapper ends
        // its group with `kill -KILL 0`, which must not be this test's.
        use std::os::unix::process::CommandExt as _;
        // A test beside this one that forks while the copy is open makes the
        // exec "text file busy" for a moment.
        let spawn = || {
            std::process::Command::new(&manager)
                .args(["-c", &script])
                .process_group(0)
                .env("W", wrapper)
                .current_dir(&root)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
        };
        let mut started = spawn();
        for _ in 0..50 {
            match &started {
                Err(e) if e.kind() == std::io::ErrorKind::ExecutableFileBusy => {
                    std::thread::sleep(std::time::Duration::from_millis(20));
                    started = spawn();
                }
                _ => break,
            }
        }
        let mut run = started.unwrap();
        let held = run.id();
        // (the step's npm, the plain one): told apart by their parents.
        let mut step = Vec::new();
        let mut plain = Vec::new();
        for _ in 0..250 {
            let table = crate::check_tree::exes();
            let npms: Vec<(u32, u32)> = table.iter().filter(|(_, _, e)| e.ends_with("/npm")).map(|r| (r.0, r.1)).collect();
            step = npms.iter().filter(|(_, pp)| table.iter().any(|(q, up, _)| q == pp && *up == held)).map(|r| r.0).collect();
            plain = npms.iter().filter(|(_, pp)| *pp == held).map(|r| r.0).collect();
            if step.len() == 1 && plain.len() == 1 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert_eq!((step.len(), plain.len()), (1, 1), "the manager never started both npms: {step:?} {plain:?}");
        let yes = orphaned_yes(&tree);
        let mut f = Fake::default();
        f.state.insert("cpd-1".into(), State::Idle);
        f.typed.insert("cpd-1".into(), false);
        f.pids.insert("cpd-1".into(), Vec::new());
        f.census = Some(vec![("cpd-1".into(), format!("{row} · working"))]);
        SCANS.with(|c| c.set(true));
        tick(&store, &f);
        SCANS.with(|c| c.set(false));
        std::thread::sleep(std::time::Duration::from_millis(100));
        let (yes_alive, step_alive, plain_alive) = (alive(&[yes]), alive(&step), alive(&plain));
        let all: Vec<u32> = [yes].into_iter().chain(step.iter().copied()).chain(plain.iter().copied()).collect();
        crate::host::Host::signal(&crate::host::LOCAL, &all, "KILL");
        let _ = run.kill();
        let _ = run.wait();
        let _ = std::fs::remove_dir_all(&root);
        let log = log_of(&store, &row);
        // wsp-833: while this row's check runs, the sweep stops nothing in its tree, the orphaned yes included.
        assert_eq!(yes_alive, vec![yes], "the orphaned yes {yes} is left alone while the check runs: {log}");
        assert_eq!(plain_alive, plain, "the plain npm {plain:?}, no job's, is left alone while the check runs: {log}");
        assert_eq!(step_alive, step, "the manager's check step's npm survives the sweep: {log}");
        assert!(!log.contains(&format!("{} `", step[0])), "and is not named as stopped: {log}");
    }
}
