//! `wsp govern` — the seat that coordinates a project's agents.
//!
//! On 2026-08-17 one workspace ran twelve agents across the `robustness`
//! backlog for a night, and it worked. It worked by convention: the seat was an
//! ordinary claim on an ordinary task that happened to be the artefact it was
//! writing, so nothing in wsp knew the difference between the agent sequencing
//! the work and the agents doing it. Two symptoms, both observed rather than
//! imagined, are what this file exists to remove:
//!
//! - `wsp wip` drew the seat as an agent that **needs you**. That reading is
//!   right for a worker — idle process on a `doing` task means a person is the
//!   blocker — and exactly wrong for a seat, which is idle between the agents
//!   it is waiting on. It was the loudest row on the panel all night and it
//!   never meant anything.
//! - `wsp flag` says *raised on every panel*, because there is nowhere better
//!   to send it. A raised hand about a `robustness` task went to the one screen
//!   a person was looking at, and the agent coordinating `robustness` could not
//!   see it at all without being told.
//!
//! # What a governor is, of the three things it could have been
//!
//! **A property of a workspace, recorded against a project.** Not a claim: the
//! seat's claim changed twice during that night — it borrowed a task to have
//! somewhere to stand — while the seat itself did not move. Not a role on a
//! claim either, for the same reason plus one more: a seat is entitled to hold
//! no task at all, and a record that only exists while it does would blink out
//! every time it put work down.
//!
//! A workspace, not a pane, because a pane is the most perishable identifier
//! a host has — the same argument that keys claims on workspaces. An agent that
//! is cleared and restarted in place is the same seat with a shorter memory,
//! and the record should survive that even though the thread does not.
//!
//! That is where the record is **kept**, and it is not where "is this pane the
//! seat" is **answered**: a workspace holds more than one agent, so the coarse
//! read hands the custodial identity to whoever else walks in. The record keeps
//! both halves and [`governs`] carries the argument — worklist-035.
//!
//! # …and what it turned out to be, once a person had to talk to one
//!
//! The record above routes a raised hand and it is not a **position**. Ed,
//! 2026-08-17, on holding two governorships from one workspace: *"I don't see
//! you as governor, I still see you as robustness/078 — and you've not been
//! moved to sit below the wsp line as I would expect."* The decision on
//! robustness-048 settles the shape:
//!
//! **A governor is a slot on a project, and the agent in it is a custodian
//! rather than a claimant.** It is a third kind of node beside projects and
//! tasks, and that is affordable only because it is a *slot* — no status of its
//! own, no prose, no lifecycle, nothing to finish. What it adds to the model is
//! one edge that did not exist: an agent can be assigned to a **project**.
//! Every other assignment in wsp is agent-to-task.
//!
//! Three things follow, and each one is a thing a person can see:
//!
//! - **It has a place.** [`Slot`] is what the panel draws under the project it
//!   belongs to — not under whatever task its occupant borrowed to have
//!   somewhere to stand, because position is what a tree means.
//! - **It is addressable.** `wsp govern <project> --tell` speaks to whoever is
//!   in the slot now, and the panel's `T` is the same sentence from the row.
//!   Addressing the *position*, never the pane: the pane the agent started in
//!   is display only, and [`occupant`] asks the runner who is in that workspace
//!   at the moment of speaking.
//! - **It outlives its occupant.** A slot with nobody in it still draws, still
//!   answers, and can be filled again. `--clear` vacates and leaves the slot
//!   standing; `--remove` is the separate decision that this project has no
//!   governor at all.
//! - **And one agent holds one of them.** See [`governs`]: taking a second slot
//!   hands the first back, because a record that says an agent is in two
//!   positions is one nothing can draw and nobody can vacate.
//!
//! **An agent assigned to a slot gets different instructions.** Not "you have
//! been claimed onto robustness-048, begin work" but "you are the custodian of
//! this project": it sequences, directs, reviews and holds the record for
//! everything beneath it, rather than finishing one piece of work and standing
//! down. That sentence is [`crate::cmd_spawn::Handover::Custodian`], and the
//! brief that arrives with it is the project's rather than a task's — see
//! [`crate::cmd_brief`].
//!
//! # Per hierarchy, and the chain that makes absence cheap
//!
//! `wsp` has a seat; `robustness` may have its own; a sub-project may have one.
//! That is the rule tags, decisions and the handbook already follow — inherited
//! down the chain, specialised at each level — and it falls out of keying the
//! record on the project: [`seat_for`] asks the task's project, then its parent,
//! then its parent, and takes the first answer. One per level is a real
//! arrangement and not the expected one, which is why the panel draws a
//! *vacancy* only where there is no slot above it.
//!
//! **The chain always terminates, because the person is the governor of last
//! resort.** A flag with no seat anywhere above it is raised on every panel,
//! which is exactly what happens today. So the normal state — no governor
//! anywhere — is one missing file, one `BTreeMap::new()`, and every behaviour
//! in this tree unchanged. That is the whole answer to "what happens when there
//! is no governor", and it is why nothing here has a default to configure.
//!
//! # The key is a **scope**, and a running worklist is asked first
//!
//! `governors.json` is keyed on a project id *or* a worklist slug, and
//! [`seat_for`] tries the worklist before the project chain:
//!
//! ```text
//! a task in a *running* worklist  ->  that worklist's seat
//! otherwise, its project          ->  that project's seat, then its parents
//! otherwise                       ->  every panel
//! ```
//!
//! **The routing had to move with the work, because moving it is what the work
//! was being moved for.** The `batch` was made a project *because* a governor
//! seat is per-project and flag routing follows it, which cost 26 tasks a move
//! into a project and a move back out. A worklist references its members
//! instead, so a hand raised on `render-071` at 3am reaches whoever is running
//! the batch tonight rather than whoever governs `render` in general — and
//! nothing has to be moved for that to be true.
//!
//! The step in front is **not** a second escalation policy. It is one more
//! level on the same walk, and it does not stop at a list nobody is sitting in:
//! a worklist with no seat falls through to the project chain, which is where a
//! list composed out of one backlog was being answered for anyway.
//!
//! One key space, both ways — `Store::scope_taken` is where that is enforced,
//! and it is what buys `wsp govern <slug> --take` with no flag of its own. Only the *routing*
//! asks whether a list is running: a seat is taken on a list before it starts,
//! because that is how somebody comes to be there to start it.
//!
//! # A coordination point, not an approval gate
//!
//! Nothing in that night's work needed permission from the seat. It needed
//! sequencing and review, and both are things the seat *does* rather than
//! things other agents wait on. So no verb in wsp consults a governor before
//! acting: a governor changes who is **expected to look** at a raised hand and
//! how a seat is **drawn**, and changes nothing about what any agent may do.
//! A gate here would put a round-trip in front of every agent for the benefit
//! of none, and there is a test at the bottom of this file that says so.
//!
//! The one exception is a guard rather than a gate, and it runs in the other
//! direction: `wsp despawn` refuses to end a governing pane without `--force`,
//! because the seat is the one agent that cannot be restarted without losing
//! the thread. It costs the seat, not the agents under it.
//!
//! # Testing anything in this file needs `wsp sandbox`
//!
//! `WSP_HOME` and `WSP_STATE` isolate the store and **not the seats**: a
//! backend is one per machine, and a verb here that reaches a seat reaches a
//! real one whatever store it was pointed at. Measured the hard way on
//! 2026-08-17 — `wsp govern robustness -w w1` against a temporary store
//! renamed the live governor's own window. `wsp sandbox` (robustness-013) is
//! the tool: its own seats and its own store.
//!
//! # It costs nothing until something is addressed to it
//!
//! `wsp brief` is read on every request of every session, so a line added here
//! is paid tens of thousands of times over a night. The seat line is drawn only
//! when a seat exists above the pane reading it, and the flag receipt names the
//! seat only when it found one. With no governor set, every output in this tree
//! is byte-for-byte what it was.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{json, Value};

use crate::resolve::Index;
use crate::store::Store;
use crate::util::{self, Paint};
use crate::base::args::Args;

pub use crate::governors::{
    claim_seat, count_unseated, forget_unseated, host_of, is_primary, last_seat, mark_stood_down, reseat_failed,
    reseat_why, seat_for, seat_held, seat_of_scope, stood_at, vacancy, vacate, Seat, Vacancy, SEAT_CLAIMED_FOR,
    STOOD_DOWN,
};
use crate::governors::{seat_of, str_at};
pub use crate::place::{governs, seat_query};
/// The verbs this module answers to, each with the help it carries. `main` and
/// the help text are assembled from these; nothing in `main.rs` names them.
pub const VERBS: &[crate::verbs::Verb] = &[
    crate::verbs::Verb {
        names: &["govern"],
        run: govern,
        help: &[
            crate::verbs::Help {
                section: crate::verbs::Section::Agents,
                order: 330,
                text: r##"  wsp govern [<proj>]               who is in every seat, or in the one named.
                                    Reports only: it never takes a seat"##,
            },
            crate::verbs::Help {
                section: crate::verbs::Section::Agents,
                order: 340,
                text: r##"  wsp govern <proj> --take          take the custodial seat on a project: raised
                                    hands under it arrive here instead of on a
                                    person's panel, and this pane stops reading
                                    as an agent that has stalled. Refused to a
                                    pane that has ever verified"##,
            },
            crate::verbs::Help {
                section: crate::verbs::Section::Agents,
                order: 350,
                text: r##"  wsp govern [<proj>] --clear       stand down and leave the seat open; --remove
                                    takes the seat off the project altogether"##,
            },
            crate::verbs::Help {
                section: crate::verbs::Section::Agents,
                order: 360,
                text: r##"  wsp govern <proj> --tell "…" | -  say something to whoever is in that seat —
                                    the panel's T, from a shell. Direction is
                                    long prose full of identifiers, so reach for
                                    `--tell -`, or `--from FILE`: between double
                                    quotes a shell runs every backtick in it, and
                                    the message arrives fluent with the nouns gone"##,
            },
            crate::verbs::Help {
                section: crate::verbs::Section::Agents,
                order: 370,
                text: r##"  wsp govern <proj> --rotate        the handover as one verb, and a custodian's
                                    last act: seats the successor, waits until
                                    its first turn starts, moves the seat, and
                                    ends your pane itself once it exits — the
                                    successor is never asked to. Failing says
                                    so, exits non-zero, and you are still the seat"##,
            },
            crate::verbs::Help {
                section: crate::verbs::Section::Agents,
                order: 380,
                text: r##"  wsp govern <proj> --ending        end the pane a rotation replaced; --rotate
                                    starts it for you, detached. By hand, only
                                    from that pane, when --rotate said it failed"##,
            },
            crate::verbs::Help {
                section: crate::verbs::Section::Agents,
                order: 390,
                text: r##"  wsp govern <proj> --reseat        fill a slot nobody is in, on the kind and
                                    tier the seat was running at. The daemon
                                    does this by itself for a list that is
                                    running; by hand is for a post nobody has
                                    started yet"##,
            },
            crate::verbs::Help {
                section: crate::verbs::Section::Agents,
                order: 400,
                text: r##"  wsp govern <proj> --model M [--effort E]
                                    the tier this seat's successors start on,
                                    recorded without touching the pane in it"##,
            },
        ],
    },
];

/// Moved down to [`crate::governors`] (wsp-438), for the list verbs and the
/// message verbs to read without reaching up into the seats.
pub use crate::governors::{room_of, slots, whereabouts, Slot};

#[cfg(test)]
use crate::governors::seat_above;

/// A seat as a receipt names it: *the `x` governor · room* for a project's or a
/// list's, and *`ed`'s primary* for `primary:ed` (`wsp-485`) — a user's primary
/// is filed under no room here, and a receipt that said "the primary:ed governor
/// · " ended on nothing.
pub fn seat_words(governors: &BTreeMap<String, Value>, seat: &Seat) -> String {
    match crate::governors::user_of_primary(&seat.scope) {
        Some(user) => format!("{user}'s primary"),
        None => format!("the {} governor · {}", seat.scope, whereabouts(governors, seat)),
    }
}

/// The words a row is marked with when a governor's work order started it,
/// followed by that governor's scope and the seat it opened (`wsp-216`).
pub const ORDERED_BY: &str = "work order from the seat of ";

/// The scope whose governor's work order started this row, off the newest
/// [`ORDERED_BY`] line in its log — unless a run started it since, which makes
/// it the run's.
pub fn started_by(task: &crate::model::Task) -> Option<String> {
    let log = task.section("Log")?;
    for line in log.lines().rev() {
        if line.contains(crate::cycle::STARTED_BY) {
            return None;
        }
        if let Some((_, rest)) = line.split_once(ORDERED_BY) {
            let scope = rest.split(" · ").next().unwrap_or_default().trim();
            return (!scope.is_empty()).then(|| scope.to_string());
        }
    }
    None
}

/// The seat that answers for one task: its running list's, else the seat
/// whose work order started it while that seat is filled, else `project`'s
/// walk — the task's own, or the pane's where the caller asked from one
/// (`wsp-216`).
///
/// **The starter before the project.** On 2026-10-07 wsp-224 and wsp-226 were
/// started by the wsp-process seat, and their review notices went to the wsp
/// seat — the project's, which had not started them and could not act on them
/// — until a person relayed them. A row a governor started outside its own
/// running list is that governor's to read when it lands, so its review, its
/// hands and its questions go there. **A running list still comes first**: a
/// member of tonight's run is answered for by whoever runs it, whoever spawned
/// it. And only while the starter's seat is filled — a seat stood down or
/// dead hands the row back to the walk, rather than holding a review for
/// nobody.
pub fn seat_for_task(
    governors: &BTreeMap<String, Value>,
    index: &Index,
    list: Option<&str>,
    task: &crate::model::Task,
    project: Option<&str>,
    allocated_to: Option<&str>,
) -> Option<Seat> {
    // The login is read only for an allocated row: an unallocated one walks as
    // it always did and touches no file.
    let login = allocated_to.and_then(|_| crate::address::logged_in_user());
    seat_for_task_as(governors, index, list, task, project, allocated_to, login.as_deref())
}

/// [`seat_for_task`] told who is logged in here (`wsp-485`): an allocation to
/// another user ends at that user's `primary:<user>` whether or not a primary
/// is seated on this spoke. The pure form, for a caller that has the login in
/// hand and for tests.
pub fn seat_for_task_as(
    governors: &BTreeMap<String, Value>,
    index: &Index,
    list: Option<&str>,
    task: &crate::model::Task,
    project: Option<&str>,
    allocated_to: Option<&str>,
    login: Option<&str>,
) -> Option<Seat> {
    if governors.is_empty() && allocated_to.is_none() {
        return None;
    }
    if let Some(seat) = list.and_then(|l| seat_for(governors, index, Some(l), None, None)) {
        return Some(seat);
    }
    if let Some(seat) = started_by(task).and_then(|s| governors.get(&s).and_then(|rec| seat_of(&s, rec))) {
        return Some(seat);
    }
    crate::governors::seat_for_as(governors, index, None, project, allocated_to, login)
}

/// The seat that answers for one task, asked once.
///
/// **The walk [`seat_for`] makes, with the store reads that feed it, and it
/// exists because two receipts were each spelling it out.** `wsp flag` says
/// *raised to the … governor* and `wsp ask` says *asked of the … governor*, and
/// `wsp-146` needed the seat itself out of the second one — so the two walks
/// were about to become three. Three definitions of *who answers for this* is
/// how the seat exception gets lost, and `cmd_govern::needs_a_person` has already
/// lost it once.
///
/// The list first, because a member of tonight's run is answered for by whoever
/// is running it rather than by whoever governs the project it happens to live
/// in — which is the same sentence [`seat_for`]'s own docs give, and is why
/// neither receipt writes it again.
pub fn answering_seat(store: &Store, task: &crate::model::Task) -> Option<Seat> {
    let index = Index::new(store.projects());
    let lists = crate::worklist::Running::read(store);
    let governors = store.governors();
    let allocated = store.allocated_to(&task.id);
    seat_for_task(&governors, &index, lists.list_for(task), task, task.project.as_deref(), allocated.as_deref())
}

/// Is this stopped agent a person's problem?
///
/// The rule `wip` and the panel have both always applied — a process running no
/// turn on a `doing` task means whoever is working it has stopped and a person
/// is the blocker — with the one exception the seat creates. A governor is idle
/// *between* the agents it is sequencing, which is most of the time, and
/// reading that as a stall marked the busiest agent on the machine as stuck.
///
/// Here rather than at the three call sites so the exception is stated once. It
/// was already the same expression written out three times; it is now the same
/// expression with a reason attached, written out none. Whether the pane is a
/// seat comes in as a bool because the two callers know it differently — `wip`
/// has the map in hand, the panel has already joined it onto the row — and
/// neither should have to hold the other's shape to ask the question.
///
/// The first argument is named `stopped` and not `idle`, and robustness-083
/// renamed it because the two are not the same and the difference was three
/// silent failures wide. `agent_status == "idle"` is one of the *three* words
/// a runner had for a pane running no turn — `done` and `blocked` are the others,
/// and on this machine on 2026-08-19 four of twelve agents were answering
/// `done`. Every one of them was stopped on live work and reported as busy.
/// [`crate::place::State::turn_in_flight`] is the reading that answers this
/// without enumerating any runner's spelling.
///
/// The rule itself is `wsp-view`'s (wsp-308), so the stage web-chrome draws
/// over `State`'s seats reads it with this code.
pub fn needs_a_person(stopped: bool, doing: bool, seat: bool) -> bool {
    wsp_view::stage::needs_a_person(stopped, doing, seat)
}

/// Put a workspace in a project's slot, and say whom it displaced.
///
/// Taken by [`govern`] from a pane that is already sitting there, and by
/// [`crate::cmd_spawn`] on behalf of a workspace it has just opened — which is
/// the whole reason this is a function rather than four lines inside the
/// command. A custodian spawned into a new workspace is the *normal* way a slot
/// gets filled now, and that caller has no environment of its own to read.
/// What a host calls a workspace, and the pane in it, that holds a slot.
///
/// The sidebar is the other tree a person reads, and until this it described
/// the seat by the task it had borrowed: measured 2026-08-17 on the live seat,
/// `robustness/078 · build a design artefact fo…`, with nothing anywhere
/// saying seat, `robustness` or `wsp`. A position that is invisible in the one
/// place you look all day is a position in name only.
///
/// The pane wears it too, which is the other half of the same lesson. A pane is
/// named after the work in it — and a custodian holds no work, so releasing its
/// borrowed claim left the panel drawing the position as `unassigned`. What a
/// slot's occupant is doing *is* the position, so that is its name.
///
/// The mark leads so the name is recognisable as ours without matching text —
/// see [`is_governor_label`], which is what stops a claim writing a task's title
/// over it.
/// The words. Ed's, 2026-08-17, on a row that read `▣ unassigned` after the
/// custodian released the task it had borrowed: *a custodian holding no task is
/// not unassigned and not empty — it is the governor of its project, which is
/// the most assigned thing on the panel.*
///
/// One string for every surface — the panel row, the pane and workspace names
/// a host shows, `wsp wip`'s column — and each says the **project**, because
/// that is the one fact a slot always knows and the one an agent's own name can
/// never supply. `seat` is the vocabulary of the record and `slot` of the model;
/// this is what a person reads.
///
/// No glyph. `▣` is wsp's mark for the position and every surface of wsp's draws
/// it in its own first column, so a label carrying one too came out as `▣ ▣
/// governor · wsp` in the census at the foot of the panel. A sidebar with no
/// mark column gets the words, which is what it had for a task as well.
pub fn governor_of(project: &str) -> String {
    // The one slot that governs nothing is not called a governor where a
    // person reads it (`wsp-279`); [`is_governor_label`] still protects it.
    if is_primary(project) {
        return PRIMARY_LABEL.to_string();
    }
    format!("governor · {project}")
}

/// What the primary interface's workspace and pane are called — see
/// [`governor_of`].
pub const PRIMARY_LABEL: &str = "primary interface";

/// Whether a name is one a slot put there.
///
/// Matched on the phrase, the way [`crate::cmd_agent`] matches a task's name on
/// its scope: the one part of the string nobody types by hand. What it protects
/// is the label of a workspace and a pane that hold a position — a claim
/// renames both after the work, which is right for a worker and wrong for a
/// governor, whose work *is* the position.
pub fn is_governor_label(label: &str) -> bool {
    label.trim_start().starts_with("governor · ") || label.trim() == PRIMARY_LABEL
}

/// A seat refused to a pane because it has verified somebody's work.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Verifier {
    /// The pane, or the room, that verified.
    pub seat: String,
    /// The member it verified.
    pub member: String,
    /// When that pass was opened.
    pub at: String,
}

impl Verifier {
    /// The refusal, naming the pane and the pass, for whoever asked.
    pub fn refusal(&self, scope: &str) -> String {
        format!(
            "wsp: {} verified {} (the pass opened {}) - a pane that has verified never holds a governor seat; \
             nothing was written to the {scope} seat",
            self.seat, self.member, self.at
        )
    }
}

/// The pass this room or pane verified in, if it ever verified anything.
///
/// Both ids are asked because a compound seat is its own room and either may be
/// the one the record is about to carry; a room named with `-w` and no pane is
/// asked as itself — verifiers are compound seats, so that is one id twice.
///
/// Asked of the pane now under the id, by when it was opened: an earlier pane's
/// pass does not bar the one that has its name (`wsp-1194`).
pub fn ever_verified(store: &Store, workspace: &str, pane: &str) -> Option<Verifier> {
    let mut tasks = store.tasks();
    tasks.extend(store.archived_tasks());
    [pane, workspace].into_iter().filter(|s| !s.is_empty()).find_map(|seat| {
        let born = crate::verification::pane_born(store, seat);
        crate::verification::verified_in(&tasks, seat, born.as_deref()).map(|(member, pass)| Verifier {
            seat: seat.to_string(),
            member,
            at: pass.at,
        })
    })
}

/// Put a workspace in a seat, and say whose seat it took — or refuse, because
/// the pane in it has verified.
///
/// **The refusal is here, in the one function that writes an occupant, and not
/// at the doors.** `wsp-197`: cpd-332, wsp-179's verifier, ran a bare `wsp
/// govern <scope>` and was written into two seats. `wsp-176` had already shut
/// `spawn --verify --govern`, and that door being shut did nothing for the one
/// beside it. `--take`, `spawn --govern`, a rotation, the reconciler's reseat
/// and `resume` all arrive here, so a door added tomorrow is covered by not
/// being able to write a seat any other way. A verifier reads the work it is
/// judging; a governor directs it. One pane holding both is a judge of its own
/// direction, and a finished verifier is still that pane.
///
/// Refused before anything is written: the seat this workspace holds is not
/// handed back, and governors.json is not touched.
pub fn take(store: &Store, project: &str, workspace: &str, pane: &str) -> Result<Option<(Seat, String)>, Verifier> {
    if let Some(v) = ever_verified(store, workspace, pane) {
        store.log_event(
            "governor-refused",
            json!({ "project": project, "workspace": workspace, "pane": pane, "verified": v.member, "pass": v.at }),
        );
        return Err(v);
    }
    // Taking a seat somebody else is in is allowed and is said out loud. The
    // alternative is a refusal on a record whose whole content is "an agent is
    // sitting here", which goes stale every time a session ends without
    // standing down — and a seat you cannot take back after a crash is worse
    // than one that changes hands with a line of output.
    //
    // The room comes along beside the seat, read here rather than after the
    // write below — `room_of` would answer for a record this call is about to
    // overwrite, and the displaced room is exactly what the write erases.
    let displaced = store.governors().get(project).and_then(|rec| {
        let was = str_at(rec, "workspace");
        (was != workspace).then(|| seat_of(project, rec).map(|s| (s, was))).flatten()
    });

    // One agent, one governorship. Taking a second slot stands this workspace
    // down from the one it held, the way claiming a second task hands off the
    // first rather than quietly leaving it claimed — and for the same reason:
    // a record that says an agent is in two places is a record nothing can draw
    // and nobody can vacate. The slot it leaves stays on its project, empty.
    //
    // The room and not the pane, which is the asymmetry worklist-035 leaves
    // behind and it is deliberate: **a read must be exact and a write must be
    // conservative.** A wrong yes on a read is silent — a worker exempted from
    // `needs_a_person` for its whole life. A pane-exact write here would be the
    // opposite failure: a seat re-taken from a new pane in the same room would
    // leave the old record standing, and two records naming one workspace is a
    // shape `occupant` cannot resolve.
    if let Some(had) = governs(&store.governors(), &seat_query(workspace, None)).filter(|p| p != project) {
        vacate(store, &had);
    }

    // The thread is kept when the room is. An agent re-running `wsp govern`
    // in the seat it already holds — which `wsp resume` does, and which a
    // custodian does by hand after a `/clear` — must not erase the session it
    // is running under, because the window between wiping it and the census
    // learning it again is a window in which a restart loses the seat for
    // good. A *different* workspace is a different occupant and starts
    // with nothing recorded, which is the same rule read from the other end.
    let kept = store
        .governors()
        .get(project)
        .filter(|rec| str_at(rec, "workspace") == workspace)
        .map(|rec| {
            (
                str_at(rec, "session"),
                str_at(rec, "cwd"),
                str_at(rec, "kind"),
                str_at(rec, "model"),
                str_at(rec, "effort"),
            )
        })
        .unwrap_or_default();
    store.set_governor(
        project,
        json!({
            "workspace": workspace,
            "pane": pane,
            "host": util::hostname(),
            "since": util::now_iso(),
            "session": kept.0,
            "cwd": kept.1,
            // The kind travels with the session because it is half of the same
            // answer: an id nobody can say which binary to hand it to is not a
            // thread anybody can pick up.
            "kind": kept.2,
            // The tier, for the same reason and one step further: a seat is the
            // most expensive agent in a run, and a successor handed "whatever
            // the settings say now" is a rotation that quietly changes cost.
            // `wsp-117`, and `note_started` is what puts the real answer here — a
            // `wsp govern` typed by a person takes over an agent that is already
            // running and must not restate its tier, which is why these are kept
            // rather than cleared here.
            "model": kept.3,
            "effort": kept.4,
        }),
    );
    store.log_event("governor-set", json!({ "project": project, "workspace": workspace }));
    Ok(displaced)
}

/// The rotation this pane is the named successor of, if one is in flight.
///
/// The brief's key into the handover record. A record is written the moment a
/// successor's seat exists and names both ends — the pane to end and the pane
/// the instruction is for — so the successor's first sight of its job carries
/// the predecessor's ending with it, read off the store rather than out of the
/// typed work order. That channel is the one piece of handover state that does
/// not go through the store, which is exactly why it can be dropped at all;
/// see [`crate::cmd_spawn::rotate`] for the whole argument.
///
/// `(scope, from)` — what this pane is about to hold, and whose pane to end
/// once it holds it. `None` for every pane on the machine but one.
pub fn incoming(
    handovers: &BTreeMap<String, Value>,
    pane: Option<&str>,
) -> Option<(String, String)> {
    let pane = pane?;
    handovers
        .iter()
        .find(|(_, rec)| str_at(rec, "to") == pane)
        .map(|(scope, rec)| (scope.clone(), str_at(rec, "from")))
}

/// Why the ending a handover record owes was not carried out, once
/// `wsp govern <scope> --ending` has tried and failed. `None` while it is owed
/// or running, and there is no record at all once it has succeeded, because
/// `despawn` consumes it.
///
/// This is the record's one terminal state that stays on disk. It is kept so
/// that the successor's brief can say its predecessor is still running, and
/// why. It is not an instruction: the successor is never the one who ends it
/// (`wsp-128`). The next rotation of the scope overwrites it, and a person's
/// `wsp despawn --pane <from>` consumes it.
pub fn ending_failed(handovers: &BTreeMap<String, Value>, scope: &str) -> Option<String> {
    handovers
        .get(scope)
        .and_then(|rec| rec.get("failed"))
        .and_then(Value::as_str)
        .filter(|why| !why.is_empty())
        .map(str::to_string)
}

/// Is a rotation into this pane still in flight — named successor, slot not yet
/// moved?
///
/// The window [`crate::cmd_spawn::rotate`] holds open on purpose: the record is
/// written the moment the successor's seat exists, and the slot moves last,
/// once the successor's first turn is confirmed. Between those two the
/// successor is a live agent holding an ending it has not earned yet, and the
/// pane it has been told to end is the one running `rotate`.
///
/// Written once because two surfaces ask it and would drift apart on the day it
/// mattered: the brief phrases the seat line differently either side of the
/// move, and `despawn` refuses on one side of it. It is a predicate over two
/// values its callers already hold rather than a reader of its own — the same
/// bargain [`needs_a_person`] makes, for the same reason.
///
/// `governed` is what this pane holds the slot of *now* ([`governs`]);
/// `incoming` is what [`incoming`] found. Nothing in flight, no rotation
/// pending — which is every pane on the machine but one, for the seconds a
/// handover takes.
pub fn rotation_pending(governed: Option<&str>, incoming: Option<&(String, String)>) -> bool {
    matches!(incoming, Some((scope, _)) if governed != Some(scope.as_str()))
}

/// Record against each seat what the backend says is sitting in it: the session
/// it is running under, the tree it was started in, and its kind.
///
/// The seat-shaped half of [`crate::cmd_agent::learn_sessions`], and separate
/// from it for one reason that is not tidiness: a binding is keyed on a **pane**
/// and a seat on a **workspace**, so the two cannot share a loop over the same
/// key. Everything else about them is the same judgement, and the argument for
/// both rules lives on that function: silence is not a correction, a different
/// session is. The cwd travels with the session because a transcript resumed in
/// the wrong tree is worse than one not resumed at all — `claude --resume`
/// takes the id and inherits the directory from wherever it is run. The kind
/// travels with them for `core-031`'s reason and is judged the same way; the
/// argument for observing it rather than declaring it is on
/// [`crate::cmd_agent::learn_sessions`] and is not repeated here.
///
/// Called from `sync`, which reads every pane on every tick and therefore pays
/// no round-trip for this, and from `spawn`, which asks once the moment its
/// custodian is up. Returns how many records changed, which is zero on every
/// tick after the one where an agent started.
///
/// **The pane is in the tuple because this is a writer.** Keyed on the room it
/// was the same fault as everywhere else, in the one place where it corrupts
/// rather than merely mis-draws: a second agent in a governed workspace has a
/// different session id, so the record's `session` was rewritten to the
/// *worker's* on the next tick — and `session` is what `wsp resume` uses to
/// bring the custodian back. A seat sharing a room would have been resumed as
/// its neighbour. worklist-035; [`governs`] carries the argument.
pub fn learn_seats<'a>(
    store: &Store,
    seen: impl Iterator<Item = (&'a str, &'a str, &'a str, &'a str, &'a str)>,
) -> usize {
    let governors = store.governors();
    // Workspace -> project, computed once: `governs` is a scan, and a machine
    // running twenty panes would otherwise scan the whole file per pane.
    let learned: Vec<(String, String, String, String)> = seen
        .filter(|(_, _, session, _, _)| !session.trim().is_empty())
        .filter_map(|(workspace, pane, session, cwd, kind)| {
            let project = governs(&governors, &seat_query(workspace, Some(pane)))?;
            let seat = seat_of(&project, governors.get(&project)?)?;
            // The session and the kind are the two fields a change is judged
            // on, and the cwd is not: a cwd that has moved under a session wsp
            // already knows is a backend answering about a pane whose shell has
            // `cd`-ed, and the tree the agent was *started* in is the one to
            // bring it back in.
            //
            // The kind joins the test rather than riding along with it because
            // of the seats that already exist: their session was learned
            // yesterday and will not change again, so a test on the session
            // alone would leave every one of them kindless for life.
            let moved =
                seat.session != session || (!kind.trim().is_empty() && seat.kind != kind);
            moved.then(|| {
                (project, session.to_string(), cwd.to_string(), kind.to_string())
            })
        })
        .collect();
    if learned.is_empty() {
        return 0;
    }
    store.locked(|| {
        let governors = store.governors();
        for (project, session, cwd, kind) in &learned {
            // Re-read inside the lock, for `learn_sessions`' reason: a
            // `wsp govern` landing between the two readings has moved the slot
            // to another workspace, and writing back from the stale copy would
            // put this session on somebody else's seat.
            let Some(mut rec) = governors.get(project).cloned() else { continue };
            let Some(o) = rec.as_object_mut() else { continue };
            o.insert("session".to_string(), json!(session));
            if !cwd.is_empty() {
                o.insert("cwd".to_string(), json!(cwd));
            }
            // Silence is not a correction, the rule `learn_sessions` states: a
            // pane whose agent has died reports no kind, and that is the moment
            // the recorded one is worth the most.
            if !kind.trim().is_empty() {
                o.insert("kind".to_string(), json!(kind));
            }
            store.set_governor(project, rec);
            store.log_event(
                "session-learned",
                json!({ "project": project, "session": session, "cwd": cwd, "kind": kind }),
            );
        }
    });
    learned.len()
}

// ---- what a seat is, and what is wrong with it ----------------------------
//
// Three facts about a seat that are not "who is in it", added by `wsp-148`
// because the reconciler has to decide *whether to replace* an occupant and so
// has to know how the last one was started, and because "empty" has to survive
// being counted.
//
// They live on the governor record rather than in a file of their own for the
// reason `repair`'s module docs give for a member's `## Log`: whatever state
// this is, it is a property of *this seat* and every verb that moves a seat
// already rewrites the whole record — `take`, `vacate`, `learn_seats` — so a
// second file is a second thing to keep in step with them, and the day one
// forgets is the day the reconciler reseats a seat that is working.

/// The tier the seat's agent is running at, off the record.
///
/// **`None` means "the settings tier", and it is not a failure.** A governor is
/// deliberately not given the governed default — `cmd_spawn::governed` returns
/// nothing for `--govern`, and `a_govern_spawn_onto_the_same_scope_keeps_the
/// _settings_tier` holds that line on purpose — so a seat whose settings file
/// states nothing records nothing and is handed back as `(None, None)`, which
/// is exactly what the spawn that filled it used. That is the whole of what this
/// reader buys: the successor of a seat is started the way that seat was, and
/// not the way the settings file happens to read at the moment it is replaced.
///
/// `wsp-117`. The row also asks for a *bounded* default for the most expensive
/// seat in a run, and this is deliberately not that: bounding a governor is a
/// decision about what tier a governor should be, and reversing a tested one is
/// not a side effect of recording one.
pub fn tier_of(governors: &BTreeMap<String, Value>, scope: &str) -> (Option<String>, Option<String>) {
    let Some(rec) = governors.get(scope) else { return (None, None) };
    let read = |k: &str| {
        rec.get(k)
            .and_then(Value::as_str)
            .filter(|v| !v.is_empty())
            .map(str::to_string)
    };
    let live = (read("model"), read("effort"));
    // **Under `last` as well, and a live record's top level is usually empty of
    // both.** A governor whose pane died is *vacated* before the reconciler
    // looks, and vacating moves the whole of the seat under `last` — so the
    // reading a reseat does is nearly always this one, and a reader that only
    // looked at the top level would find the tier on exactly the records nobody
    // needs it on. Mirrors [`room_of`]: live first, the way back second.
    if live.0.is_some() || live.1.is_some() {
        return live;
    }
    let Some(last) = rec.get("last") else { return live };
    let read = |k: &str| {
        last.get(k)
            .and_then(Value::as_str)
            .filter(|v| !v.is_empty())
            .map(str::to_string)
    };
    (read("model"), read("effort"))
}

/// Put the kind and tier a seat was actually started at on its record.
///
/// **The kind as well, because nothing else writes it on compound.** It was
/// only ever learned off a census by `learn_seats`, so every compound governor
/// `wsp-148` reseated on 2026-10-06 — cpd-338, -339 and -340 — went on record
/// with `kind: ""`, and the next reseat of an opencode seat would have read the
/// default and moved it onto claude.
///
/// **Written by the two callers that start an agent, after they have resolved
/// it, and by nobody else.** `wsp spawn --govern` knows what it passed;
/// `rotate_as` knows what it passed. `take` runs before either, and clearing
/// the field there instead would throw away the tier of a seat a person is
/// taking over — which is the case where the agent in the room is not being
/// replaced and its cost is not being changed.
pub fn note_started(store: &Store, scope: &str, kind: &str, model: Option<&str>, effort: Option<&str>) -> bool {
    store.edit_governor(scope, |rec| {
        let Some(o) = rec.as_object_mut() else { return false };
        o.insert("kind".into(), json!(kind));
        o.insert("model".into(), json!(model.unwrap_or_default()));
        o.insert("effort".into(), json!(effort.unwrap_or_default()));
        true
    })
}

/// Give back a claim [`claim_seat`] took, for a caller whose spawn failed and
/// that will not be retried on a timer — `wsp spawn --primary`, pressed by a
/// person. The reconciler keeps its claim on a failure ([`reseat_failed`]) so
/// that it does not retry every minute; a button pressed again is a person
/// asking again, and a twenty-minute lock-out would be the answer to nobody.
pub fn release_seat_claim(store: &Store, scope: &str) {
    store.edit_governor(scope, |rec| rec.as_object_mut().is_some_and(|o| o.remove("reseating").is_some()));
}

/// `wsp govern <scope> --model M --effort E`: the tier this seat's successors
/// start on, recorded on a seat that is already standing.
///
/// **The pane is not touched** (`wsp-177`). A rotation or a reseat reads the
/// tier off the record, and before `wsp-177` `spawn --govern` never wrote it.
/// So a seat a person started at opus/high had lost that tier by its first
/// rotation, and the only ways to put it back were to end a working governor
/// or to edit `governors.json` by hand. The agent in the seat keeps running as
/// it was started. What changes is what its successor is started on, which is
/// what the line printed says.
///
/// A filled seat only. An empty one is filled at a tier by `wsp spawn -p
/// <scope> --govern --model … --effort …`, which now records it.
fn set_tier(store: &Store, args: &Args) -> i32 {
    let index = Index::new(store.projects());
    let Some(needle) = args.rest.first() else {
        eprintln!("usage: wsp govern <project|worklist> --model M --effort E");
        return 2;
    };
    let Some(scope) = scope_of(store, &index, needle) else {
        eprintln!("{}", crate::util::no_such("project or worklist", &needle));
        return 1;
    };
    let governors = store.governors();
    let Some(seat) = seat_of_scope(&scope, &governors) else {
        eprintln!("wsp: nobody holds the {scope} seat - `wsp spawn -p {scope} --govern --model M --effort E` fills it at a tier");
        return 1;
    };
    let kind = crate::cmd_spawn::seat_kind(&governors, &scope);
    // A flag left off keeps what the seat had, so `--effort high` alone does not
    // drop a recorded model.
    let (was_model, was_effort) = tier_of(&governors, &scope);
    let model = args.get("model").filter(|m| !m.is_empty()).or(was_model);
    let effort = args.get("effort").filter(|e| !e.is_empty()).or(was_effort);
    // The checks `wsp spawn` makes, because this is the tier a spawn will be
    // handed later, with nobody watching it come up.
    let how = crate::agent_commands::of(&kind);
    if let Err(e) = how.tier(model.as_deref(), effort.as_deref()) {
        eprintln!("wsp: {e}");
        return 2;
    }
    if let Some(why) = how.unattended(model.as_deref()) {
        eprintln!("wsp: a governor's successor starts with nobody watching, and {why}");
        return 2;
    }
    note_started(store, &scope, &kind, model.as_deref(), effort.as_deref());
    let tier = format!(
        "{}, {} effort",
        model.as_deref().unwrap_or("the settings model"),
        effort.as_deref().unwrap_or("the settings")
    );
    store.log_event("governor-tier", json!({ "project": scope, "model": model, "effort": effort }));
    crate::store::log_line(store, &format!("{scope}: the seat's successors start at {tier} (set by hand; {} runs as it was started)", seat.pane));
    println!("{scope}: successors of this seat start at {tier}");
    println!("  {} itself keeps running as it was started", seat.pane);
    0
}

/// The seat's agent, resolved through the port — as it is *now*, which is not
/// necessarily the pane it started in.
///
/// The record names a workspace because that is the durable half, and the pane
/// on it can go stale — an agent cleared and restarted comes back on another
/// pane, possibly on another backend entirely. So anything that speaks to a
/// slot asks whichever backend answers for it at the moment of speaking, and a
/// slot answered by nobody is a vacancy rather than a stale address.
///
/// **Off `locate_seat` over `local_backends()`, the same fold `wsp tell` and
/// `wsp answer` make** (`compound-077`, `compound-091`) — not one backend's
/// pane list alone, which is what stopped a `compound`-hosted governor from
/// ever being found. `backends` is the caller's, not built here: it is a fan-out over
/// every backend this machine can spawn onto, and a caller that already paid
/// for one (`wsp answer`'s own `locate_seat`, a loop over several seats) is not
/// made to pay for it twice.
///
/// # The room stood in for the pane, and it no longer can
///
/// Before `compound-092` gave every agent an id of its own, an agent cleared
/// and restarted in the same window was found by asking who else was
/// standing in that *workspace* — sound with one agent in the room, a guess
/// with two, and worklist-035 is the night that guess went wrong. That fallback
/// was the old host's furniture: wsp has had no workspace of its own to ask since
/// `compound-092`, and a `compound` seat has no workspace at all to fall back
/// to.
///
/// **What replaces it is a fact this process already keeps twice over.** An
/// agent gets a row in `agents.json` the moment it claims, and a claim names
/// its agent as `agent_id` (both `cd68f27`) — so *unassigned* is a join over
/// two files this process owns, no socket and no backend asked. `store` never
/// keeps a claim past the task it was on: `clear_claim` runs the moment one
/// ends, so there is no state here for "claimed, but finished" to occupy — an
/// agent with no claim in `store.claims()` is the whole of "holds no claim",
/// and the harder reading (no claim, or every claim already finished) is not a
/// second case this store can be in.
///
/// **Scoped to agents started since this seat was taken**, because the room
/// used to buy that scoping for free and an unqualified "the one unassigned
/// agent on the machine" is answering a different question — a fleet can be
/// mid-restart on more than one seat at once, and another seat's turnover is
/// not this one's replacement. More than one candidate is exactly the
/// ambiguity the old fallback refused to guess through, so it reads the same
/// way here: the caller gets *the seat is empty*, which is true, and which
/// names the repair.
pub fn occupant<'a>(
    store: &Store,
    backends: &'a [Box<dyn crate::place::Place>; 1],
    seat: &Seat,
) -> Option<(&'a Box<dyn crate::place::Place>, crate::place::Seated)> {
    // The recorded pane first, if a backend still answers for it and
    // something is sitting there.
    if let Some((place, row)) = crate::cmd_agent::locate_seat(backends, &seat.pane) {
        if !row.agent.kind.is_empty() {
            return Some((place, row));
        }
    }
    // **Then the room, and this is `compound-174`.** A record can name no
    // pane and still name the seat exactly: a compound seat has no separate pane
    // behind it, so one id is the room AND the seat in it, and `wsp govern` in
    // one wrote the room and left the pane empty. Looking only at the pane is
    // then looking in a field that is empty by construction, and the answer
    // was *the seat is empty* for a seat with somebody sitting in it — which
    // is how a governor on a compound seat could be drawn by `wip` and told
    // nothing by every verb that reaches one.
    //
    // `room_of` and not `Seat::workspace`, because `compound-096` took that
    // field off the struct deliberately; the record's own key is the durable
    // one and every other reader here already goes through it.
    //
    // **This is a lookup, not a widening.** The match is exact, so a
    // `workspace` like `w1`, a room, resolves only to a seat literally named
    // `w1`, and no seat has that name. A room that holds several panes still
    // answers *empty*, which is the despawn guard's hazard arriving by
    // another road if this ever stops being true.
    let room = room_of(&store.governors(), &seat.scope);
    if !room.is_empty() && room != seat.pane {
        if let Some((place, row)) = crate::cmd_agent::locate_seat(backends, &room) {
            if !row.agent.kind.is_empty() {
                return Some((place, row));
            }
        }
    }
    let claims = store.claims();
    let claimed: BTreeSet<String> = claims
        .values()
        .filter_map(|c| c.get("agent_id").and_then(Value::as_str))
        .map(str::to_string)
        .collect();
    let mut unassigned = store
        .agents_held()
        .into_iter()
        .filter(|(id, rec)| !claimed.contains(id) && str_at(rec, "started") > seat.since);
    let (_, rec) = match (unassigned.next(), unassigned.next()) {
        (Some(only), None) => only,
        _ => return None,
    };
    crate::cmd_agent::locate_seat(backends, &str_at(&rec, "seat")).filter(|(_, row)| !row.agent.kind.is_empty())
}

/// What a name means as a **scope**: a worklist slug, or a project.
///
/// One key space, enforced at the moment a name is handed out
/// (`Store::scope_taken`), so at most one of the two can answer and the order
/// settles nothing — except between an exact name and a fuzzy one. That is why
/// the exact worklist is asked before [`Index::find`], whose last resort is a
/// unique id prefix, and the fuzzy worklist after it: a list called `batch`
/// must not lose its own name to a project whose id merely begins with it.
///
/// **The status is not asked.** A seat is taken on a list before it runs —
/// that is how somebody comes to be sitting there to start it — and it is only
/// the routing in [`seat_for`] that cares whether the run has begun.
/// The scope this needle names — a worklist slug or a project id. `pub(crate)`
/// because `wsp govern <scope> --rotate` resolves its subject through this same
/// one key space and must refuse a name nothing governs before anything else
/// happens.
pub fn scope_of(store: &Store, index: &Index, needle: &str) -> Option<String> {
    let n = needle.trim().to_ascii_lowercase();
    if n.is_empty() {
        return None;
    }
    // Before either half of the key space, which cannot hold it: a reserved
    // name, so the order decides nothing and the fuzzy match below cannot take
    // `primary` for a project whose id begins with `pri`.
    if is_primary(&n) {
        return Some(n);
    }
    if store.worklist(&n).is_some() {
        return Some(n);
    }
    if let Some(proj) = index.find(&n) {
        return Some(proj.id.clone());
    }
    let mut near = store.worklists().into_iter().filter(|w| w.id.starts_with(&n));
    match (near.next(), near.next()) {
        (Some(w), None) => Some(w.id),
        _ => None,
    }
}

/// `wsp govern [<scope>] [--clear|--remove|--tell "…"]`, and the two flags that
/// are whole other verbs: `--rotate` and `--reseat`.
pub fn govern(store: &Store, args: &Args) -> i32 {
    // Rotation is not an edit to this seat — it ends it, by handing it to
    // somebody else. It lives with the placement machinery in `cmd_spawn`,
    // which is what seats the successor, and is routed from here because the
    // verb a custodian types names this one. See [`crate::cmd_spawn::rotate`].
    if args.has("rotate") {
        return crate::cmd_spawn::rotate(store, args);
    }
    // Filling a slot nobody is in, which is the same machinery and the same
    // successor with no predecessor. Routed here for the same reason and because
    // the reconciler runs it as this verb — `wsp-148`. A person can run it too,
    // which is the point: the daemon filling a seat and a person filling it are
    // one verb, so a "wsp will do it" is not a different action from doing it.
    if args.has("reseat") {
        let index = Index::new(store.projects());
        let Some(needle) = args.rest.first() else {
            eprintln!("usage: wsp govern <project|worklist> --reseat");
            return 2;
        };
        let Some(scope) = scope_of(store, &index, needle) else {
            eprintln!("{}", crate::util::no_such("project or worklist", &needle));
            return 1;
        };
        // **Refuses a stand-down as firmly as it refuses an occupied seat, and
        // for the same reason: this verb is how the reconciler asks, so honouring
        // the decision here is what keeps it — a person who ran `--clear` and
        // watched a governor come up anyway would be right to say the flag does
        // nothing.**
        if stood_at(&store.governors(), &scope).is_some() {
            eprintln!("wsp: the {scope} seat was stood down - leaving it down");
            match is_primary(&scope) {
                true => eprintln!("wsp: `wsp spawn --primary` fills it if that changes"),
                false => eprintln!("wsp: `wsp spawn -p <project> --govern` fills it if that changes"),
            }
            return 1;
        }
        // **Refuses what the reconciler would not have asked about, and that is the
        // whole of it.** Asking "does the record name a pane" instead strands
        // every scope whose recorded pane has since died — which is the ordinary
        // shape of the thing this row exists to repair, so the daemon would count
        // the vacancy, launch this verb, and be refused once a minute for ever.
        // Live on `tokenhub-spec-sync`, whose count reached 54.
        //
        // One question, one function: [`crate::repair::reading`]. The cost is a
        // reading of the backend on a path that already opens panes, and the
        // alternative is a second opinion to keep in step with the first.
        if matches!(
            crate::repair::reading(store, crate::cycle::seats(), &scope),
            crate::repair::Occupancy::Occupied
        ) {
            eprintln!("wsp: the {scope} seat has somebody in it - nothing to reseat");
            // **The claim stays, and the refusal is recorded against it.** The
            // reconciler takes it before it launches this process, so giving it
            // back here meant the very next pass tried again — and a refusal
            // this verb keeps making is one it will keep making.
            reseat_failed(store, &scope, "the seat has somebody in it");
            return 1;
        }
        let code = crate::cmd_spawn::reseat(store, &scope);
        // **Every way out without a seat is an outcome in `cycle.log`**
        // (`wsp-151`). Some of the ways out of the spawn record why and some
        // only print it to a stderr nobody reads, which left Linux lists at
        // "seating a successor" with nothing after it. One record here, only
        // where nothing more particular was written after the claim.
        if code != 0 && !crate::governors::vacancy(&store.governors(), &scope).backed_off() {
            reseat_failed(store, &scope, &format!("`wsp govern {scope} --reseat` exited {code} with no seat opened"));
        }
        return code;
    }
    // After `--rotate` and `--reseat`, which take the same two flags as the
    // tier to start their successor on.
    if args.has("model") || args.has("effort") {
        return set_tier(store, args);
    }
    // The other half of a rotation, run by the pane being ended. `--rotate`
    // starts it detached; see [`crate::cmd_spawn::carry_out_ending`].
    if args.has("ending") {
        return crate::cmd_spawn::carry_out_ending(store, args);
    }
    let p = Paint::new();
    let index = Index::new(store.projects());
    let (workspace, pane) = room_and_pane(args.get("workspace").as_deref());
    let governors = store.governors();

    if args.has("clear") || args.has("remove") {
        return stand_down(store, &index, args, workspace.as_deref());
    }

    // Nothing named: report. Inside a workspace that is the answer to "what am
    // I the seat for, and who is the seat above me"; outside one there is no
    // such question, so it is the roster. Neither changes anything — a command
    // that only reports is one an agent can run without having decided.
    let Some(needle) = args.rest.first().cloned() else {
        return report(store, &index, args, workspace.as_deref(), pane.as_deref());
    };

    let Some(scope) = scope_of(store, &index, &needle) else {
        eprintln!("{}", crate::util::no_such("project or worklist", &needle));
        return 1;
    };

    // Speaking to the slot never takes it. A person naming a project and a
    // sentence is talking to whoever is in the position, and the commonest
    // mistake this shape could make — a typo in the sentence flag silently
    // making the shell that typed it the governor — is worth one branch to
    // rule out.
    if args.has("tell") {
        // `--tell` normally carries the sentence. It does not when the sentence
        // begins with a dash — the flag parser reads that as the next flag —
        // so the words after the project are taken as the sentence too, and a
        // person who types the obvious thing is not answered with a parse.
        let typed = told(args);
        // The verb this task was raised on. A governor brief is the longest
        // prose anything in wsp sends, and it is prose *about the code* — file
        // names, verb names, identifiers — so it is written with backticks,
        // and inside the double quotes a shell needs for a paragraph every one
        // of them runs a command. What arrived on 2026-08-18 was fluent with
        // the load-bearing nouns missing, and nothing at the receiving end
        // looked truncated. `-` is what `edit --overview`, `note`, `flag
        // --body` and `tell` already spell; until this it was delivered to the
        // governor as the literal word `-`, which is the same defect `wsp note`
        // was fixed for, one file along.
        // And `--from FILE` beside it, because a governor brief is the longest
        // prose anything in wsp sends and the brief that asks for one says to
        // pass it through a file. One function for all four telling verbs —
        // see [`crate::cmd_agent::from_source`].
        let text = match crate::cmd_agent::from_source(args, &typed) {
            Ok(t) => t,
            Err(code) => return code,
        };
        return tell(store, &governors, &scope, &text, args);
    }

    // **A named scope with no verb reports it, and taking it is `--take`.**
    // `wsp-197`: until this, `wsp govern <scope>` was the write, and it read
    // exactly like the bare `wsp govern` beside it that only reports — so an
    // agent asking who holds a seat was put in it. cpd-332, a verifier, asked
    // twice and was written into tokenhub-spec-sync and then ux-revamp; the
    // `tooling` seat went to cpd-276 the same way. A command an agent can run
    // without having decided must not be one that moves a position, so the
    // write is the one that has to be spelled.
    if !args.has("take") {
        return report_scope(store, args, &governors, &scope);
    }

    let Some(ws) = workspace else {
        eprintln!("wsp: no workspace — pass -w, or run it from a seat");
        return 2;
    };

    if let Err(code) = crate::cmd_role::gate_slot(store, &scope, crate::cmd_role::SlotMove::Take(&ws)) {
        return code;
    }

    // What this workspace is giving up by taking this, read before the write
    // rather than after it. One agent holds one governorship, so `take` hands
    // the old one back — and a hand-over that happens silently is one you find
    // out about from a panel a day later.
    //
    // Asked of the room and not of this pane, for [`take`]'s reason: what is
    // being handed back is a *write*, and a write leaves the coarse reading
    // alone deliberately.
    let handed_back = governs(&governors, &seat_query(&ws, None)).filter(|p| p != &scope);
    // That hand-back empties a slot, so it is gated as one (`wsp-1136`).
    if let Some(was) = &handed_back {
        let act = crate::cmd_role::SlotMove::HandBack { to: &scope, room: &ws };
        if let Err(code) = crate::cmd_role::gate_slot(store, was, act) {
            return code;
        }
    }
    let displaced = match take(store, &scope, &ws, pane.as_deref().unwrap_or_default()) {
        Ok(d) => d,
        Err(v) => {
            eprintln!("{}", v.refusal(&scope));
            return 1;
        }
    };

    if args.json() {
        println!(
            "{}",
            json!({
                // The key keeps the word `project` while the value has become a
                // scope, on the bar this change is held to: with no worklist
                // running every output in this tree is byte-for-byte what it
                // was, and a renamed key is a broken reader for the benefit of
                // a name.
                "project": scope,
                "workspace": ws,
                "displaced": displaced.map(|(_, room)| room),
                "stood_down_from": handed_back,
            })
        );
        return 0;
    }
    println!("{} {}", p.cyan("▣"), p.bold(&scope));
    if let Some((_, room)) = displaced {
        println!("  {}", p.dim(&format!("taken from {room}")));
    }
    // Not in the same grey as the hint below it. One agent holds one
    // governorship, so this line is the whole of an eviction: the seat it names
    // goes open, and `wsp govern <that scope> --tell` stops reaching this
    // workspace the moment it prints — which is how a peer finds out, on
    // 2026-08-19, that the seat it was addressing had moved. The seat that lost
    // it had read this line and not weighed it, so the second half is the
    // consequence spelled out rather than left to be inferred from "open".
    if let Some(was) = &handed_back {
        println!("  {} {}", p.yellow("stood down from"), p.bold(was));
        println!("  {}", p.dim("that seat is open — --tell no longer reaches you there"));
    }
    println!("  {}", p.dim("raised hands here reach this workspace · wsp govern --clear to stand down"));
    0
}

/// The room and the pane a governor taking a seat right now should record, and
/// the whole of `compound-174`'s first fault in one function.
///
/// Three cases, in this order, and the order is the argument:
///
/// 1. **`-w` names a room this process is not standing in.** The pane is
///    `None`, deliberately: the process's own pane says nothing about who is
///    sitting in *that* room, stamping it would point the despawn guard at a
///    pane in another workspace, and asking with it would ask the wrong
///    question. Unchanged by this row.
/// 2. **A seat, which is a compound seat** (`compound-105`, `compound-174`).
///    `WSP_SEAT_ID` names it, and a compound seat has no separate pane behind
///    it, so that one id is the room *and* the seat in it. Both fields are
///    filled with it.
///
/// Case 2 is what the verb could not do before: it read another host's
/// environment, found nothing, and refused — advice that was wrong on a
/// compound seat. With `-w` forced, the record was then written with an empty
/// pane, which is the delivery half fixed in [`occupant`].
fn room_and_pane(named: Option<&str>) -> (Option<String>, Option<String>) {
    if let Some(ws) = named {
        return (Some(ws.to_string()), None);
    }
    match crate::place::seat_from_env() {
        Some(seat) => {
            let id = seat.to_string();
            (Some(id.clone()), Some(id))
        }
        None => (None, None),
    }
}

/// The sentence as it was typed, out of the three shapes the flag parser can
/// hand it over in.
///
/// `--tell` normally carries the sentence as its value. It does not when the
/// sentence begins with a dash, because the parser reads that as the next flag
/// — so the words after the project are taken as the sentence too, and a person
/// who types the obvious thing is not answered with a parse. That fallback is
/// also what makes `--tell -` work without a case of its own: a lone dash is
/// not a value either, so it lands in `rest` and comes back out here.
fn told(args: &Args) -> String {
    match args.get("tell") {
        Some(t) if t != "true" => t,
        _ => args.rest[1..].join(" "),
    }
}

/// `wsp govern <scope> --tell "…"` — a sentence for whoever is in the slot.
///
/// The surface the position was missing. A person has been directing the
/// governor all night through a terminal that happens to contain it, and wsp
/// knew nothing about any of it; this is that conversation addressed to the
/// **post** instead of to a pane somebody had to find first.
///
/// Through [`crate::agent_commands`], because how a sentence reaches an agent
/// is a fact about the agent's kind and not about its host. And with no `/clear`
/// in front of it, unlike every hand-over in `panel::verbs`: a work order is
/// given to an agent that has just finished something else, where this is a
/// word to one that is in the middle of a night's sequencing. Emptying the
/// governor's context to speak to it would destroy the one thing the position
/// exists to hold.
fn tell(store: &Store, governors: &BTreeMap<String, Value>, scope: &str, text: &str, args: &Args) -> i32 {
    let text = text.trim();
    if text.is_empty() {
        eprintln!("wsp: nothing to say");
        return 2;
    }
    // **`seat_held`, the shared reader, and this was the third one to get it
    // wrong** — `wsp govern --tell` on a scope `reconcile` vacated used to say
    // *"no seat on `scope`"* and drop the sentence, while `wsp-148`'s own
    // reconciler counted that same record's emptiness and went looking for a
    // successor. `wsp-174` named `ask`, `flag` and `--tell` as the three verbs
    // affected; the first two reach this through `wake::say` and this is the
    // third.
    let Some(seat) = seat_held(scope, governors) else {
        eprintln!("wsp: no seat on `{scope}` — wsp govern {scope} --take fills it");
        return 1;
    };
    // The retry refusal, and it stays. **This is a person at a keyboard, and
    // this verb has never refused to deliver** — it is the other three verbs
    // `wsp-146` moved, and what it changed about this one is where the words go,
    // not whether a deliberate repeat is honoured. `wake::Tell` bypasses
    // `already_sent` for the opposite reason: a level re-raising is ordinary and
    // a retry is not.
    let sent = crate::cmd_agent::Sent::new(
        scope,
        &format!("the {scope} seat"),
        seat.pane.as_str(),
        seat.pane.as_str(),
        text,
        args,
    );
    if let Some(ago) = sent.already_sent(store) {
        if !args.has("again") {
            return crate::cmd_agent::twice(&sent, ago, &Paint::new());
        }
    }
    // **The spool first, and the daemon delivers it** — `wsp-146`. This used to
    // resolve the occupant and type at the pane here, which meant a governor in
    // the middle of a turn was told *not ready — working* and the sentence was
    // lost. "Busy" now means later and the record is the seat's spool; the gate,
    // the acknowledgement and the retry are `crate::wake`'s, one implementation,
    // and the receipt below is the same report it prints for anybody else.
    let report = crate::wake::say(store, scope, text, None);
    if args.json() {
        println!(
            "{}",
            json!({ "target": scope, "pane": seat.pane, "id": sent.id, "told": report.arrived(),
                    "held": report.held, "why": report.why })
        );
    } else {
        println!("{}", report.said(&format!("the {scope} seat"), &Paint::new()));
    }
    0
}

/// `wsp govern --clear [<project>]` — this workspace stops being the seat.
///
/// Bare, it stands down from everything this workspace holds, because a session
/// ending does not end one seat at a time. Named, it stands down the scope you
/// name and leaves anything else standing.
///
/// **That plural is legacy being healed, not an arrangement to compose.** One
/// agent holds one governorship — the decision, and the two questions it makes
/// unanswerable, are in [`governs`] — and [`take`] stands a workspace down from
/// whatever it held before. So two scopes on one workspace is a store written
/// before that rule or edited around it — this one held two for a night — and
/// it heals the next time anybody takes a seat. `--clear <scope>` is here to
/// survive that state, not to build it: a seat wanting `wsp` covered while it
/// runs `robustness` is asking for the chain [`seat_for`] walks, which answers
/// with a different agent. Said here, 800 lines from the decision, because this
/// paragraph read as a description of how governorship works cost a night on
/// 2026-08-19 — a seat took a second scope not expecting the eviction that
/// [`governs`] and [`take`] both document, lost the first, and with it the
/// address `wsp govern <scope> --tell` reaches it by, so a peer could not reach
/// it at all.
///
/// `--clear` vacates and `--remove` takes the slot off the project, and the
/// difference is which of the two facts changed. An agent standing down is a
/// fact about the agent — the position is still the project's, still drawn,
/// still fillable by the next one. Deciding a project needs no governor at all
/// is a fact about the project, and it is rare enough to be worth typing.
fn stand_down(store: &Store, index: &Index, args: &Args, workspace: Option<&str>) -> i32 {
    let p = Paint::new();
    let governors = store.governors();
    let remove = args.has("remove");
    let held: Option<String> = match args.rest.first() {
        Some(needle) => match scope_of(store, index, needle) {
            Some(scope) => Some(scope),
            None => {
                eprintln!("{}", crate::util::no_such("project or worklist", &needle));
                return 1;
            }
        },
        None => match workspace {
            // Coarse for [`take`]'s reason — this is the write side. A bare
            // `--clear` stands the *room* down, because a session ending is a
            // room emptying and a custodian back on a new pane must still be
            // able to give up the seat it holds.
            Some(ws) => governs(&governors, &seat_query(ws, None)),
            None => {
                eprintln!("wsp: no workspace — pass -w, or name the scope");
                return 2;
            }
        },
    };

    if let Some(scope) = &held {
        let act = match remove {
            true => crate::cmd_role::SlotMove::Remove,
            false => crate::cmd_role::SlotMove::Clear,
        };
        if let Err(code) = crate::cmd_role::gate_slot(store, scope, act) {
            return code;
        }
    }

    // **The stand-down is recorded on both branches, and unconditionally on this
    // one.** `vacate` answers whether it emptied anything, and the commonest use
    // of `--clear` is sealing a seat that is *already* empty — which is exactly
    // the case where there is nothing to vacate and the most need to say so. A
    // person who has just watched a seat refuse to stay closed is not helped by
    // being told the record was already fine.
    //
    // `--remove` leaves the sentence instead of nothing for the same reason: it
    // used to delete the record, and a deleted record reads to the reconciler as
    // a post nobody has ever filled — which is the case it seats at once. That
    // made the stronger of the two flags no stronger at all.
    let cleared = held.filter(|proj| match remove {
        true => {
            let gone = store.clear_governor(proj);
            if gone {
                store.log_event("governor-cleared", json!({ "project": proj }));
            }
            mark_stood_down(store, proj);
            true
        }
        false => {
            vacate(store, proj);
            mark_stood_down(store, proj);
            true
        }
    });

    if args.json() {
        println!("{}", json!({ "cleared": cleared, "removed": remove }));
    } else {
        match (&cleared, remove) {
            (None, _) => println!("{}", p.dim("this workspace is nobody's seat")),
            (Some(proj), true) => {
                println!("{} {}", p.dim("no seat any more on —"), proj);
                println!("  {}", p.dim("recorded as stood down; wsp will not fill it"));
            }
            (Some(proj), false) => {
                println!("{} {}", p.dim("stood down, seat left open —"), proj);
                println!("  {}", p.dim("wsp will not fill it; `wsp spawn -p <project> --govern` if that changes"));
            }
        }
    }
    0
}

/// What a roster line says about who is in a slot: the room and pane, the host
/// it is held from, or why it is empty and what fills it.
fn who_is_in(store: &Store, governors: &BTreeMap<String, Value>, s: &Slot) -> String {
    match (&s.occupant, s.elsewhere()) {
        (Some(o), _) if o.pane.is_empty() => room_of(governors, &s.scope),
        (Some(o), _) => format!("{} · {}", room_of(governors, &s.scope), o.pane),
        (None, true) => format!("on {}", s.host),
        (None, false) => {
            // **Both the door and the fact that wsp opens it by itself.**
            // `wsp-148` gave the daemon the job of filling a vacancy on a
            // running list, and a roster that still says only `wsp spawn ...
            // --govern fills it` would be teaching a reader to do by hand
            // what the machine now does on its own — and would say nothing
            // about the case that matters, which is whether the daemon is the
            // thing that is going to fill it.
            let list = store.worklist(&s.scope).map(|w| w.status());
            let auto = list.is_some_and(|st| st.is_running());
            // **A stand-down outranks every other sentence here**, including
            // the one the daemon is about to make true. `wsp-148` gave the
            // reconciler the job of filling a vacancy on a running list, and
            // until this branch existed a seat Ed had closed by hand still
            // read `the daemon seats this one` — so the roster instructed the
            // reader to wait for exactly the thing the person had just
            // refused. The date is on it because *which* is the question: a
            // governor that died is worth chasing, a position somebody left
            // empty is not.
            let down = stood_at(governors, &s.scope).map(util::local_hm).unwrap_or_default();
            if !down.is_empty() {
                format!(
                    "stood down at {down} · wsp will not fill it — \
                     `wsp spawn -p <project> --govern` if that changes"
                )
            } else if list == Some(crate::model::WorklistStatus::Done) {
                // **Before the claim, which a done list can still carry**
                // (`wsp-216`): `wsp-acceptance-fixes` closed with a failed
                // reseat's claim on its record, and this read "a successor is
                // being seated" for a week about a list nobody will seat again.
                "empty · the list is done, so nobody is coming".to_string()
            } else if let Some(at) = Some(vacancy(governors, &s.scope)).filter(Vacancy::backed_off).and_then(|v| v.reseating) {
                // Nobody is coming until the claim goes stale, and what is said
                // to it meanwhile goes to the seat above (`wsp-216`).
                format!(
                    "empty · the reseat failed, and wsp tries again after {}",
                    util::local_hm(at + SEAT_CLAIMED_FOR)
                )
            } else if vacancy(governors, &s.scope).reseating.is_some() {
                // **A claim in flight outranks the daemon's own sentence**,
                // because it changes what a reader should do: a claim means
                // wsp has already opened the successor, so a person running
                // `wsp govern <scope> --reseat` here would be opening a
                // second one — which is `wsp-114`'s three governors for one
                // run. It says so rather than reporting an emptiness that is
                // already being dealt with.
                "empty · a successor is being seated - do not reseat by hand".to_string()
            } else if auto {
                "empty · the daemon seats this one".to_string()
            } else {
                "empty · wsp spawn -p <project> --govern fills it".to_string()
            }
        }
    }
}

/// `wsp govern <scope>`: who is in that one seat, and how to take it. Writes
/// nothing — `wsp-197`, and the reason is on the branch in [`govern`] that
/// sends a named scope here.
fn report_scope(store: &Store, args: &Args, governors: &BTreeMap<String, Value>, scope: &str) -> i32 {
    let p = Paint::new();
    let slot = slots(governors).into_iter().find(|s| s.scope == scope);
    if args.json() {
        println!(
            "{}",
            json!({
                "project": scope,
                "workspace": slot.as_ref().and_then(|s| s.occupant.as_ref()).map(|_| room_of(governors, scope)),
                "pane": slot.as_ref().and_then(|s| s.occupant.as_ref()).map(|o| o.pane.clone()),
                "filled": slot.as_ref().is_some_and(Slot::filled),
                "taken": false,
            })
        );
        return 0;
    }
    let who = match &slot {
        Some(s) => who_is_in(store, governors, s),
        None => "no seat".to_string(),
    };
    println!("{} {}  {}", p.dim("·"), p.bold(scope), p.dim(&who));
    println!("  {}", p.dim(&format!("nothing changed · `wsp govern {scope} --take` puts this workspace in it")));
    0
}

/// What is seated: this workspace's own, the seat above it, or the whole roster.
fn report(store: &Store, index: &Index, args: &Args, workspace: Option<&str>, pane: Option<&str>) -> i32 {
    let p = Paint::new();
    let governors = store.governors();
    // "What am I the seat for" is a read, so it is the pane's — a worker
    // sharing a room with a custodian is not the custodian. See [`governs`].
    let mine: Option<String> = workspace.and_then(|ws| governs(&governors, &seat_query(ws, pane)));

    let slots = slots(&governors);
    // Each list's home, for the slots that are lists (`wsp-263`): the roster
    // draws a list's post under the project's its seat answers to.
    let homes: BTreeMap<String, String> =
        slots.iter().filter_map(|s| Some((s.scope.clone(), crate::worklist::home_of_scope(store, &s.scope)?))).collect();

    if args.json() {
        let seats: Vec<Value> = slots
            .iter()
            .map(|s| {
                json!({
                    // The project a list's post stands under, and `null` for
                    // a project's or a list with no home.
                    "under": homes.get(&s.scope),
                    // `project` for the reason the receipt above keeps it: the
                    // key is what a reader was written against and the value is
                    // now a scope.
                    "project": s.scope,
                    "workspace": s.occupant.as_ref().map(|_| room_of(&governors, &s.scope)),
                    "pane": s.occupant.as_ref().map(|o| o.pane.clone()),
                    "filled": s.filled(),
                    "host": s.host,
                    "since": s.since,
                })
            })
            .collect();
        println!("{}", json!({ "workspace": workspace, "governs": mine, "seats": seats }));
        return 0;
    }

    if slots.is_empty() {
        println!("{}", p.dim("no seats — wsp govern <scope> --take takes one"));
        return 0;
    }
    // Vacant slots draw too, and that is the point of the list: a position
    // nobody is standing in is the row you are reading this to find.
    //
    // A list's post is drawn under the first post on its walk up — its home
    // project's, or the nearest above that — which is the one it answers to,
    // filled or not; with none, at the top. Its home is named whenever it is
    // not the post it hangs from.
    let row = |s: &Slot, indent: &str, tail: String| {
        let here = mine.as_deref() == Some(s.scope.as_str());
        let mark = if here { p.cyan("▣") } else { p.dim("·") };
        let who = who_is_in(store, &governors, s);
        println!("{indent}{} {}  {}{}", mark, p.bold(&s.scope), p.dim(&who), p.dim(&tail));
    };
    let post_above = |s: &Slot| -> Option<String> {
        let home = homes.get(&s.scope)?;
        std::iter::once(home.clone()).chain(index.ancestors(home)).find(|up| governors.contains_key(up))
    };
    let under = |s: &Slot, post: Option<&str>| match homes.get(&s.scope) {
        Some(h) if post != Some(h.as_str()) => format!(" · under {h}"),
        _ => String::new(),
    };
    for s in slots.iter().filter(|s| post_above(s).is_none()) {
        row(s, "", under(s, None));
        for l in slots.iter().filter(|l| post_above(l).as_deref() == Some(s.scope.as_str())) {
            row(l, "  └ ", under(l, Some(&s.scope)));
        }
    }
    if mine.is_none() {
        // Where a hand raised *here* would go. The question an agent asks is
        // never "who are the seats" — it is "who is mine" — and the roster
        // above answers the first without answering the second.
        let project = crate::cmd_agent::current_project(store, args, index).ok().flatten();
        // The task in hand as well as the project, because the first step of
        // the walk is keyed on the task: an agent standing on a member of
        // tonight's list is answered for by the list, and a roster that told it
        // otherwise would be wrong about the one thing it was asked.
        let held = crate::cmd_agent::task_in_hand(
            &store.bindings(),
            &store.claims(),
            crate::place::my_pane().as_deref(),
            workspace,
        );
        let lists = crate::worklist::Running::read(store);
        let task = held.as_deref().and_then(|t| store.find_task(t));
        let list = task.as_ref().and_then(|t| lists.list_for(t));
        let found = match &task {
            Some(t) => seat_for_task(&governors, index, list, t, project.as_deref(), store.allocated_to(&t.id).as_deref()),
            None => seat_for(&governors, index, None, project.as_deref(), None),
        };
        match found {
            Some(s) if s.vacant => {
                println!("{}", p.dim(&format!("work here reaches the {} seat, which wsp is filling", s.scope)))
            }
            Some(s) => println!("{}", p.dim(&format!("work here reaches the {} seat", s.scope))),
            None => println!("{}", p.dim("no seat above this pane — raised hands reach a person")),
        }
    }
    0
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::model::Project;

    /// `wsp-485`: the receipt for an ask to `primary:ed` names ed's primary and
    /// ends there — it used to read "asked of the primary:ed governor · " with
    /// an empty room. A project's seat keeps its wording.
    #[test]
    fn a_receipt_for_a_users_primary_names_it_and_has_no_empty_room() {
        let g = seated(&[("wsp", "w1")]);
        let ed = Seat {
            scope: "primary:ed".into(),
            pane: String::new(),
            since: String::new(),
            session: String::new(),
            cwd: String::new(),
            kind: String::new(),
            vacant: false,
        };
        let said = format!("asked of {}", seat_words(&g, &ed));
        assert_eq!(said, "asked of ed's primary");
        assert!(!said.contains('·') && !said.contains("governor"), "{said}");
        let s = seat_for(&g, &tree(), None, Some("wsp"), None).unwrap();
        assert_eq!(seat_words(&g, &s), "the wsp governor · w1");
    }

    fn tree() -> Index {
        let mut wsp = Project::new("wsp");
        wsp.parent = Some("tooling".into());
        let mut rob = Project::new("robustness");
        rob.parent = Some("wsp".into());
        let mut data = Project::new("data");
        data.parent = Some("robustness".into());
        Index::new(vec![Project::new("tooling"), wsp, rob, data])
    }

    /// The message the shell rewrote, and the spelling that stops it.
    ///
    /// Every shape has to arrive as the same string, because the one that does
    /// not is the one that gets sent: `--tell -` used to reach the governor as
    /// the literal word `-`, delivered, receipted and empty of everything the
    /// sender wrote.
    #[test]
    fn the_dash_reaches_govern_as_the_stream_in_every_spelling() {
        let parse = |line: &[&str]| Args::parse(line.iter().map(|s| (*s).to_string()).collect());

        for line in [
            vec!["govern", "render", "--tell", "-"],
            vec!["govern", "render", "--tell=-"],
        ] {
            assert_eq!(told(&parse(&line)).trim(), "-", "{line:?}");
        }

        // …and a sentence is still a sentence, in both the shapes that carry
        // one: as the flag's value, and as the words after the project when it
        // begins with a dash the parser would have eaten.
        let a = parse(&["govern", "render", "--tell", "come and look at this"]);
        assert_eq!(told(&a), "come and look at this");
        let b = parse(&["govern", "render", "--tell", "--overview is the one to read"]);
        assert_eq!(told(&b), "--overview is the one to read");
    }

    fn seated(pairs: &[(&str, &str)]) -> BTreeMap<String, Value> {
        pairs
            .iter()
            .map(|(proj, ws)| {
                (proj.to_string(), json!({ "workspace": ws, "host": util::hostname() }))
            })
            .collect()
    }

    #[test]
    fn a_hand_raised_in_a_project_with_a_seat_reaches_that_seat() {
        let g = seated(&[("robustness", "w1"), ("wsp", "w9")]);
        let s = seat_for(&g, &tree(), None, Some("robustness"), None).unwrap();
        assert_eq!((s.scope.as_str(), room_of(&g, &s.scope).as_str()), ("robustness", "w1"));
    }

    /// The escalation question the overview asks, and the answer is that there
    /// is no escalation step — the walk simply does not stop at an empty level.
    #[test]
    fn a_hand_raised_where_the_local_seat_is_empty_reaches_the_one_above() {
        let g = seated(&[("wsp", "w9")]);
        let s = seat_for(&g, &tree(), None, Some("data"), None).unwrap();
        assert_eq!(s.scope, "wsp", "past robustness, which has nobody in it");
    }

    /// `wsp-263`: the seat above a list is its home project's, or the nearest
    /// seated one above that — the same walk a project scope makes from its
    /// parent — and the list's own seat is never on it. A list with no home
    /// has nothing above it.
    #[test]
    fn the_seat_above_a_list_is_its_home_projects_or_the_nearest_above_that() {
        let g = seated(&[("tonight", "w3"), ("robustness", "w1"), ("wsp", "w9")]);
        assert_eq!(seat_above(&g, &tree(), "tonight", Some("data")).unwrap().scope, "robustness");
        assert_eq!(seat_above(&g, &tree(), "tonight", Some("robustness")).unwrap().scope, "robustness", "its home itself first");
        let g = seated(&[("tonight", "w3"), ("wsp", "w9")]);
        assert_eq!(seat_above(&g, &tree(), "tonight", Some("data")).unwrap().scope, "wsp", "past an empty home");
        assert_eq!(seat_above(&g, &tree(), "tonight", None), None, "no home, nothing above");
        assert_eq!(seat_above(&g, &tree(), "robustness", None).unwrap().scope, "wsp", "a project's is unchanged");
    }

    /// The normal state, and the one that has to stay cheap: no seat anywhere
    /// is not an error, a default or a fallback seat. It is `None`, which every
    /// caller already draws as today's behaviour.
    #[test]
    fn no_seat_anywhere_above_a_project_is_simply_no_seat() {
        assert_eq!(seat_for(&BTreeMap::new(), &tree(), None, Some("data"), None), None);
        assert_eq!(seat_for(&seated(&[("robustness", "w1")]), &tree(), None, Some("tooling"), None), None);
    }

    /// A seat is reachable from below and from nowhere else. `robustness` is
    /// inside `wsp`, so the `wsp` seat answers for it; `tooling` is outside
    /// `robustness`, and a seat that answered downward would have every hand in
    /// the tree arriving at every seat in it.
    #[test]
    fn a_seat_answers_for_what_is_under_it_and_not_for_its_siblings() {
        let g = seated(&[("robustness", "w1")]);
        let index = tree();
        assert!(seat_for(&g, &index, None, Some("data"), None).is_some());
        assert_eq!(seat_for(&g, &index, None, Some("wsp"), None), None);
    }

    /// A workspace id is a host's, and a host's ids are per machine. A seat taken
    /// on the laptop is not a seat the desktop can reach, and reading it as one
    /// would address every raised hand at a workspace that does not exist here.
    #[test]
    fn a_seat_on_another_machine_is_not_a_seat_here() {
        let g: BTreeMap<String, Value> =
            [("robustness".to_string(), json!({ "workspace": "w1", "host": "somewhere-else" }))]
                .into_iter()
                .collect();
        assert_eq!(seat_for(&g, &tree(), None, Some("robustness"), None), None);
    }

    /// The step this task added, and the whole of what it is for: a hand
    /// raised on a member of tonight's run reaches **whoever is running it**,
    /// not whoever governs the project the task happens to live in.
    ///
    /// The `batch` was made a project to get this answer and it cost 26 tasks a
    /// move in and a move back out. `render-071` stays in `render` now, and the
    /// routing is what moves.
    #[test]
    fn a_hand_on_a_member_of_a_running_list_reaches_the_lists_seat() {
        let g = seated(&[("batch", "w7"), ("robustness", "w1"), ("wsp", "w9")]);
        let s = seat_for(&g, &tree(), Some("batch"), Some("robustness"), None).unwrap();
        assert_eq!((s.scope.as_str(), room_of(&g, &s.scope).as_str()), ("batch", "w7"));

        // And the same task with nothing running is answered by its project,
        // which is the sentence above read backwards: the list is the only
        // thing that changed, so it is the only thing that may change the
        // answer.
        let s = seat_for(&g, &tree(), None, Some("robustness"), None).unwrap();
        assert_eq!(s.scope, "robustness");
    }

    /// The worklist step is one more level on the same walk and not a policy of
    /// its own — so it does not stop at a list nobody is sitting in.
    ///
    /// Both shapes of "nobody": a list with no record at all, which is a run
    /// nobody has taken the seat of, and a list whose governor stood down at
    /// 4am. Either one falls through to the project chain, because the
    /// alternative is a raised hand delivered to an empty room while a seat that
    /// would have answered sits one level up.
    ///
    /// **A governor that died is not the second** (`wsp-216`): its slot is
    /// vacated and the reconciler refills a running list's post, so a hand
    /// waits there for its successor rather than going past it.
    #[test]
    fn a_list_with_nobody_in_its_seat_falls_through_to_the_project_chain() {
        let g = seated(&[("robustness", "w1")]);
        let s = seat_for(&g, &tree(), Some("batch"), Some("data"), None).unwrap();
        assert_eq!(s.scope, "robustness", "past a list with no seat, and past data");

        let (_env, store) = store("fallthrough");
        take(&store, "batch", "w7", "w7:p1").unwrap();
        take(&store, "robustness", "w1", "w1:p1").unwrap();
        assert!(vacate(&store, "batch"), "the governor died mid-run");
        let s = seat_for(&store.governors(), &tree(), Some("batch"), Some("data"), None).unwrap();
        assert_eq!((s.scope.as_str(), s.vacant), ("batch", true), "its successor is on the way, and it waits for one");

        mark_stood_down(&store, "batch");
        let s = seat_for(&store.governors(), &tree(), Some("batch"), Some("data"), None).unwrap();
        assert_eq!(s.scope, "robustness", "stood down, an empty list seat routes nothing, as an empty project one does");
    }

    /// The bar the whole change is held to, as an assertion about the routing:
    /// **with nothing running, the walk is the ancestor walk it always was.**
    /// `list` is `None` in every session that has never made a worklist, and
    /// `None` costs one `Option` that is not iterated.
    #[test]
    fn with_nothing_running_the_walk_is_the_walk_it_was() {
        let g = seated(&[("robustness", "w1"), ("wsp", "w9")]);
        let index = tree();
        for project in ["data", "robustness", "wsp", "tooling"] {
            assert_eq!(
                seat_for(&g, &index, None, Some(project), None).map(|s| s.scope),
                std::iter::once(project.to_string())
                    .chain(index.ancestors(project))
                    .find(|p| g.contains_key(p)),
                "{project}"
            );
        }
    }

    /// One key space, so a name is a project **or** a worklist and `wsp govern`
    /// takes either with no flag to say which.
    ///
    /// The order matters in exactly one place, and it is the reason the exact
    /// worklist is asked first: `Index::find`'s last resort is a unique id
    /// prefix, so a list called `batch` would otherwise lose its own name to a
    /// project called `batchelor`. Exact before fuzzy, on both sides.
    #[test]
    fn a_scope_is_a_worklist_slug_or_a_project_and_the_exact_name_wins() {
        let (_env, store) = store("scope");
        let mut wsp = crate::model::Project::new("wsp");
        wsp.name = "wsp".into();
        store.save_project(&wsp).unwrap();
        store.save_project(&crate::model::Project::new("batchelor")).unwrap();
        store.save_worklist(&crate::model::Worklist::new("batch", "Overnight batch")).unwrap();
        let index = Index::new(store.projects());

        assert_eq!(scope_of(&store, &index, "batch").as_deref(), Some("batch"), "its own name");
        assert_eq!(scope_of(&store, &index, "batchelor").as_deref(), Some("batchelor"));
        assert_eq!(scope_of(&store, &index, "wsp").as_deref(), Some("wsp"), "a project is still a scope");
        assert_eq!(scope_of(&store, &index, "bat").as_deref(), Some("batchelor"), "a unique project prefix");
        assert_eq!(scope_of(&store, &index, "nothing"), None);
        assert_eq!(scope_of(&store, &index, "  "), None);
    }

    /// A seat is taken on a list the same way it is taken on a project, because
    /// it is the same record under the same key — which is what "the key is a
    /// scope" buys and what makes `wsp govern <slug> --take` need no flag of its own.
    ///
    /// Including the rule that outlasts the change: one agent holds one of
    /// them, so a workspace that takes the list's seat hands back the project's.
    #[test]
    fn a_seat_on_a_list_is_a_seat_like_any_other() {
        let (_env, store) = store("list-seat");
        take(&store, "robustness", "w1", "w1:p1").unwrap();
        take(&store, "batch", "w1", "w1:p1").unwrap();

        assert_eq!(governs(&store.governors(), &seat_query("w1", Some("w1:p1"))).as_deref(), Some("batch"));
        let slots = slots(&store.governors());
        let robustness = slots.iter().find(|s| s.scope == "robustness").expect("the post stayed");
        assert!(!robustness.filled(), "and it was handed back, empty");
        assert_eq!(
            seat_for(&store.governors(), &tree(), Some("batch"), Some("robustness"), None)
                .map(|s| room_of(&store.governors(), &s.scope)),
            Some("w1".to_string())
        );
    }

    /// `wsp-165`, as the sentence the task gives: a barrier seat's `wsp ask`
    /// names the group's governor and not the project's ancestor. The barrier
    /// row is spawned by the list without being a member of it.
    #[test]
    fn a_barrier_seats_ask_reaches_the_governor_of_its_own_list() {
        let (_env, store) = store("barrier-ask");
        take(&store, "wsp", "w2", "w2:p1").unwrap();
        take(&store, "batch", "w1", "w1:p1").unwrap();
        let mut w = crate::model::Worklist::new("batch", "Overnight batch");
        w.body = "## Groups\n- 1  wsp-1\n".into();
        w.set_status(crate::model::WorklistStatus::Running);
        store.save_worklist(&w).unwrap();

        let mut barrier = crate::model::Task::new("Barrier: batch group 1", "wsp-2");
        barrier.project = Some("wsp".into());
        barrier.tags = vec![crate::cycle::BARRIER_TAG.to_string()];
        assert_eq!(answering_seat(&store, &barrier).map(|s| s.scope).as_deref(), Some("batch"));

        let mut other = crate::model::Task::new("something else", "wsp-3");
        other.project = Some("wsp".into());
        assert_eq!(
            answering_seat(&store, &other).map(|s| s.scope).as_deref(),
            Some("wsp"),
            "a task of nobody's list still walks the project chain"
        );
    }

    /// A workspace holds more than one agent, and only one of them is the seat.
    ///
    /// **worklist-035, and every consequence of it is on this one line.** With
    /// `governs` keyed on the room, two spawns that landed in the custodian's
    /// workspace were each told they were the custodian: exempted from
    /// [`needs_a_person`] for their whole lives, handed a custodial work order
    /// in `wsp brief`, given the seat's inbox, and renamed after the seat when
    /// they finished their tasks. One of them was a member of a running
    /// worklist, on a night nobody was reading.
    #[test]
    fn a_second_agent_in_the_seats_workspace_is_a_worker_and_not_a_co_custodian() {
        let (_env, store) = store("two-in-a-room");
        take(&store, "acc", "w1", "w1:p2").unwrap();
        let g = store.governors();

        assert_eq!(governs(&g, &seat_query("w1", Some("w1:p2"))).as_deref(), Some("acc"), "the seat itself");
        assert_eq!(governs(&g, &seat_query("w1", Some("w1:p1"))), None, "and its neighbour, which is nobody's seat");

        // The consequence, said as the predicate an unattended run depends on:
        // a worker stopped on a `doing` task is a person's problem, and sharing
        // a room with a custodian does not make it stop being one.
        assert!(
            needs_a_person(true, true, governs(&g, &seat_query("w1", Some("w1:p1"))).is_some()),
            "the worker beside the seat is still the loudest row on the panel",
        );
        assert!(
            !needs_a_person(true, true, governs(&g, &seat_query("w1", Some("w1:p2"))).is_some()),
            "and the seat is still idle between the agents it is waiting on",
        );
    }

    /// The two cases [`room_and_pane`] decides between, and the one that was
    /// missing before `compound-174` is the second. Case 1 is `-w`, whose
    /// refusal to stamp a pane is load-bearing (the despawn guard).
    #[test]
    fn a_governor_records_the_room_it_is_standing_in_on_whichever_backend_that_is() {
        let isolated = util::isolated("room-and-pane");

        std::env::set_var(crate::base::seat::SEAT_ENV, "cpd-60");
        assert_eq!(
            room_and_pane(None),
            (Some("cpd-60".to_string()), Some("cpd-60".to_string())),
            "a compound seat names itself with one id, and it is both the room and the seat in it",
        );
        assert_eq!(
            room_and_pane(Some("w9")),
            (Some("w9".to_string()), None),
            "`-w` still outranks the seat's own id: the person named the room",
        );
        drop(isolated);
    }

    /// The one caller that is genuinely asking about the *room* keeps the
    /// coarse answer, and a record with no pane on it has nothing else to give.
    ///
    /// `wsp govern -w <ws>` writes no pane — the pane it is standing in is in
    /// another workspace entirely — and `sync` names a *workspace* after its
    /// seat, which is true of the workspace however many panes are in it.
    #[test]
    fn a_room_is_asked_about_as_a_room_and_a_record_with_no_pane_answers_for_one() {
        let (_env, store) = store("room");
        take(&store, "wsp", "w1", "w1:p6").unwrap();
        assert_eq!(
            governs(&store.governors(), &seat_query("w1", None)).as_deref(),
            Some("wsp"),
            "the workspace holds a seat, which is what the workspace token says",
        );

        let hand_written = seated(&[("wsp", "w1")]);
        assert_eq!(
            governs(&hand_written, &seat_query("w1", Some("w1:p1"))).as_deref(),
            Some("wsp"),
            "no pane recorded is nothing to compare, and a seat with no address is still a seat",
        );
    }

    /// `governs` in the shape the row actually asked for: one seat, no
    /// separate workspace beside it — not through [`seat_query`], which every
    /// other test here uses because it still holds both. `whoami` is the
    /// caller that never has a workspace to offer any more, so this is its
    /// call written out directly.
    #[test]
    fn governs_answers_a_bare_seat_with_no_workspace_beside_it() {
        let (_env, store) = store("bare-seat");
        take(&store, "robustness", "w1", "w1:p1").unwrap();
        take(&store, "wsp", "w2", "w2:p1").unwrap();

        assert_eq!(
            governs(&store.governors(), &crate::place::Seat::new("w1:p1")).as_deref(),
            Some("robustness"),
        );
        assert_eq!(
            governs(&store.governors(), &crate::place::Seat::new("w2:p1")).as_deref(),
            Some("wsp"),
        );
        // A `-w` record answers for any pane of its room, exactly as it does
        // through `seat_query` — proven here from the bare pane id alone,
        // with nothing passed that names the workspace on its own.
        let room_only = seated(&[("acc", "w9")]);
        assert_eq!(
            governs(&room_only, &crate::place::Seat::new("w9:p3")).as_deref(),
            Some("acc"),
        );
        // A pane in a room nobody governs, or in no room at all, is nobody's.
        assert_eq!(governs(&store.governors(), &crate::place::Seat::new("w3:p1")), None);
        assert_eq!(governs(&store.governors(), &crate::place::Seat::default()), None);
    }

    /// The `wip` row that was wrong all night. Idle on a `doing` task is a
    /// person being the blocker for a worker and is the resting state for a
    /// seat, which spends most of its time waiting on the agents under it.
    #[test]
    fn an_idle_seat_is_not_a_person_being_the_blocker() {
        let g = seated(&[("robustness", "w1")]);
        let seat = |ws: &str| governs(&g, &seat_query(ws, Some(&format!("{ws}:p1")))).is_some();
        assert!(needs_a_person(true, true, seat("w2")), "an ordinary agent, stopped");
        assert!(!needs_a_person(true, true, seat("w1")), "the seat, between agents");
        assert!(!needs_a_person(false, true, seat("w2")), "working is never a stall");
        assert!(!needs_a_person(true, false, seat("w2")), "and neither is finished work");
    }

    /// Without a governor the rule is the one both call sites already had, to
    /// the letter. This is the cheap-when-absent promise as an assertion rather
    /// than a paragraph.
    #[test]
    fn with_no_seats_the_rule_is_exactly_what_it_was() {
        let none = BTreeMap::new();
        for (idle, doing) in [(true, true), (true, false), (false, true), (false, false)] {
            assert_eq!(needs_a_person(idle, doing, governs(&none, &seat_query("w1", Some("w1:p1"))).is_some()), idle && doing);
        }
    }

    /// **One agent, one governorship** — the reversal of what wsp-063
    /// built, decided by Ed on 2026-08-17 while looking at this seat holding
    /// two.
    ///
    /// 013's argument was that a night coordinating `robustness` while
    /// answering for `wsp` above it is one agent and not two. True of the
    /// night, and still the wrong model: it leaves two questions unanswerable
    /// in principle rather than merely hard — which row draws an agent that is
    /// in two positions, and what a vacancy looks like when the same occupant
    /// fills both. The chain is what answers "who covers `wsp` while the
    /// `robustness` governor is busy", and its answer is a different agent.
    ///
    /// Taking a second slot therefore hands the first back, the way claiming a
    /// second task hands off the first. The slot it leaves is not deleted — it
    /// is the project's, and it stays there empty.
    #[test]
    fn one_agent_holds_one_governorship_and_taking_another_hands_it_back() {
        let (_env, store) = store("one");
        take(&store, "robustness", "w1", "w1:p1").unwrap();
        assert_eq!(governs(&store.governors(), &seat_query("w1", Some("w1:p1"))).as_deref(), Some("robustness"));

        take(&store, "wsp", "w1", "w1:p1").unwrap();
        assert_eq!(governs(&store.governors(), &seat_query("w1", Some("w1:p1"))).as_deref(), Some("wsp"), "it moved");
        let slots = slots(&store.governors());
        let robustness = slots.iter().find(|s| s.scope == "robustness").expect("the post stayed");
        assert!(!robustness.filled(), "and it is empty rather than gone");

        // Another workspace's seat is untouched by either.
        take(&store, "data", "w2", "w2:p1").unwrap();
        assert_eq!(governs(&store.governors(), &seat_query("w2", Some("w2:p1"))).as_deref(), Some("data"));
        assert_eq!(governs(&store.governors(), &seat_query("w1", Some("w1:p1"))).as_deref(), Some("wsp"));
        assert_eq!(governs(&store.governors(), &seat_query("w3", Some("w3:p1"))), None);
    }

    /// A store of its own — **and the process pointed at it**, which is the half
    /// that passing a store in does not buy. Anything that fans out
    /// over machines reads the ones the *ambient* store names. See
    /// [`crate::util::isolated`].
    fn store(tag: &str) -> (util::Isolated, Store) {
        let env = util::isolated(&format!("govern-{tag}"));
        let store = Store::at(env.home(), env.state());
        store.ensure_dirs().unwrap();
        (env, store)
    }

    /// **`wsp-177`: a tier can be put on a standing seat without ending it**,
    /// and a rotation or reseat then reads it. A flag left off keeps what was
    /// there, a typo is refused before anything is written, and an empty seat
    /// is sent to `spawn --govern`, which records a tier itself.
    #[test]
    fn a_tier_is_recorded_on_a_standing_seat_and_the_pane_is_left_alone() {
        let (_env, store) = store("set-tier");
        store.save_project(&Project::new("core")).unwrap();
        let synth = |flags: &[(&str, &str)]| Args::synth("govern", &["core"], flags);

        assert_eq!(govern(&store, &synth(&[("model", "opus"), ("effort", "high")])), 1, "nobody in the seat");
        assert!(store.governors().get("core").is_none(), "and nothing written");

        take(&store, "core", "w1", "w1:p9").unwrap();
        assert_eq!(govern(&store, &synth(&[("model", "opus"), ("effort", "high")])), 0);
        let rec = store.governors()["core"].clone();
        assert_eq!((rec["model"].as_str(), rec["effort"].as_str()), (Some("opus"), Some("high")), "{rec}");
        assert_eq!(rec["pane"], "w1:p9", "the seat is the same seat");

        assert_eq!(govern(&store, &synth(&[("effort", "medium")])), 0);
        assert_eq!(tier_of(&store.governors(), "core"), (Some("opus".into()), Some("medium".into())), "the model was kept");

        assert_eq!(govern(&store, &synth(&[("model", "opsu")])), 2, "a typo is refused");
        assert_eq!(tier_of(&store.governors(), "core").0.as_deref(), Some("opus"), "and wrote nothing");
    }

    /// The property this task turns on, as an assertion: **the slot outlives
    /// its occupant.**
    ///
    /// Standing down used to delete the record, so a night ending took the
    /// position off the project with the agent, and the morning could not tell
    /// "nobody is in the seat" from "this project never had one". Vacating
    /// keeps the post and empties it: no seat to route a raised hand to — that
    /// half must go on being exact — and a row that still exists to be filled.
    #[test]
    fn standing_down_empties_the_seat_and_leaves_it_standing() {
        let (_env, store) = store("vacate");
        take(&store, "wsp", "w1", "w1:p1").unwrap();
        assert!(seat_for(&store.governors(), &tree(), None, Some("wsp"), None).is_some());

        assert!(vacate(&store, "wsp"), "there was somebody in it");
        let g = store.governors();
        assert!(g.contains_key("wsp"), "the position went with the agent");
        assert_eq!(seat_for(&g, &tree(), None, Some("wsp"), None), None, "an empty seat routes nothing");

        let slots = slots(&g);
        assert_eq!(slots.len(), 1);
        assert!(!slots[0].filled(), "drawn, and drawn as empty");
        assert!(!slots[0].elsewhere(), "empty here is not held elsewhere");

        // Filled again by the next agent, which is the whole point of keeping
        // it, and vacating twice changes nothing the second time.
        assert!(!vacate(&store, "wsp"), "already empty");
        take(&store, "wsp", "w2", "w2:p1").unwrap();
        assert_eq!(
            seat_for(&store.governors(), &tree(), None, Some("wsp"), None).map(|s| room_of(&store.governors(), &s.scope)),
            Some("w2".to_string())
        );
    }

    /// Removing is the other decision, and it is about the project rather than
    /// about the agent: this project has no governor at all. Kept separate
    /// because one of the two happens every time a session ends and the other
    /// should be typed on purpose.
    #[test]
    fn removing_a_seat_takes_the_position_off_the_project() {
        let (_env, store) = store("remove");
        take(&store, "wsp", "w1", "w1:p1").unwrap();
        assert!(store.clear_governor("wsp"));
        assert!(slots(&store.governors()).is_empty(), "no position, not an empty one");
    }

    /// A slot held from another machine is not an empty one. Reading it as
    /// empty would invite a second agent into a position that is already taken,
    /// which is the one thing a one-per-project record exists to stop.
    #[test]
    fn a_slot_filled_from_another_machine_reads_as_held_rather_than_empty() {
        let g: BTreeMap<String, Value> = [(
            "wsp".to_string(),
            json!({ "workspace": "w1", "host": "somewhere-else" }),
        )]
        .into_iter()
        .collect();
        let s = &slots(&g)[0];
        assert!(!s.filled(), "not reachable from here");
        assert!(s.elsewhere(), "and not empty either");
    }

    /// The name a seat writes on its workspace, and the test that stops a claim
    /// writing over it. Recognised on the mark rather than on the words,
    /// because the words are project ids and a person may type one.
    #[test]
    fn a_workspace_wearing_the_seats_name_is_recognisably_ours() {
        let label = governor_of("robustness");
        assert!(label.contains("robustness"), "a name that does not say which project: {label}");
        assert!(label.contains("governor"), "and says what the agent in it is: {label}");
        assert!(is_governor_label(&label));
        assert!(!is_governor_label("robustness/078 · build a design artefact"));
        assert!(!is_governor_label(""));
    }

    // ---- wsp-197: a bare govern reports, and a verifier never governs ------

    /// A member with one pass on it, verified in `pane`. `finished` is a pass
    /// that gave its verdict and whose seat was ended — the claim released, in
    /// the old vocabulary — rather than one still reading.
    pub fn verified_by(store: &Store, member: &str, pane: &str, finished: bool) {
        use crate::verification::{Ending, Pass, State};
        let mut m = crate::model::Task::new("a member", member);
        m.project = Some("core".into());
        let mut pass = Pass::opened(Some("abc1234".into()), Some("opencode".into()));
        pass.pane = Some(pane.to_string());
        if finished {
            pass.state = State::Holds;
            pass.ending = Ending::Ended;
            pass.decided = Some(util::now_iso());
            pass.text = "held".into();
        }
        crate::verification::write(&mut m, &[pass]);
        store.save_task(&m).unwrap();
    }

    fn governors_bytes(store: &Store) -> Option<Vec<u8>> {
        std::fs::read(store.state_file("governors.json")).ok()
    }

    fn govern_as(store: &Store, scope: &str, flags: &[(&str, &str)]) -> i32 {
        govern(store, &Args::synth("govern", &[scope], flags))
    }

    /// cpd-332 asked who held a seat and was put in it. Asking is a read, so it
    /// must leave the file exactly as it found it — for a seat somebody else
    /// holds, for one standing empty, and for a scope with no record at all.
    #[test]
    fn a_bare_govern_on_a_scope_reports_and_leaves_governors_json_byte_for_byte() {
        let (_env, store) = store("bare");
        store.save_project(&Project::new("core")).unwrap();
        store.save_project(&Project::new("data")).unwrap();
        store.save_project(&Project::new("verb")).unwrap();
        take(&store, "core", "w1", "w1:p1").unwrap();
        take(&store, "data", "w3", "w3:p1").unwrap();
        vacate(&store, "data");
        let before = governors_bytes(&store);

        for scope in ["core", "data", "verb"] {
            assert_eq!(govern_as(&store, scope, &[("workspace", "w2")]), 0, "{scope}");
            assert_eq!(governors_bytes(&store), before, "a bare govern on {scope} wrote to governors.json");
        }
        assert_eq!(governs(&store.governors(), &seat_query("w2", None)), None, "and w2 holds nothing");
    }

    /// The write is the one that has to be spelled, and spelled it works.
    #[test]
    fn take_seats_a_pane_that_has_never_verified() {
        let (_env, store) = store("take");
        store.save_project(&Project::new("core")).unwrap();
        // Another pane's pass is no bar to this one.
        verified_by(&store, "t-1", "cpd-7", true);

        assert_eq!(govern_as(&store, "core", &[("workspace", "cpd-3"), ("take", "true")]), 0);
        assert_eq!(governs(&store.governors(), &seat_query("cpd-3", Some("cpd-3"))).as_deref(), Some("core"));
    }

    /// The refusal is in `take`, so it is asked of the pane however it got
    /// there: verifying now, and verified earlier with the seat since ended.
    /// Each names the pane and the pass, and writes nothing — not the seat it
    /// asked for, and not the hand-back of a seat it held already.
    #[test]
    fn a_pane_that_is_verifying_or_ever_verified_is_refused_every_seat() {
        let (_env, store) = store("refused");
        store.save_project(&Project::new("core")).unwrap();
        verified_by(&store, "t-1", "cpd-7", false);
        verified_by(&store, "t-2", "cpd-8", true);
        take(&store, "wsp", "w1", "w1:p1").unwrap();
        let before = governors_bytes(&store);

        for (pane, member) in [("cpd-7", "t-1"), ("cpd-8", "t-2")] {
            let v = take(&store, "core", pane, pane).expect_err(pane);
            assert_eq!((v.seat.as_str(), v.member.as_str()), (pane, member));
            let said = v.refusal("core");
            assert!(said.contains(pane) && said.contains(member) && said.contains(&v.at), "{said}");
            assert_eq!(governors_bytes(&store), before, "{pane} was refused and governors.json moved");

            assert_eq!(govern_as(&store, "core", &[("workspace", pane), ("take", "true")]), 1, "{pane}");
            assert_eq!(governors_bytes(&store), before, "--take from {pane} moved governors.json");
        }
    }

    /// `wsp-1194`: an id is handed out again. The pane that verified under it is
    /// still barred; one opened later under the same id never verified.
    #[test]
    fn a_later_pane_with_a_verifiers_id_may_hold_a_seat_and_the_verifier_may_not() {
        let (_env, store) = store("reused");
        let opened = |pane: &str, at: &str| {
            let dir = store.state.join(crate::place_compound::SEATS).join(pane);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("seat.json"), json!({ "opened_at": at }).to_string()).unwrap();
        };
        // A pass whose seat `spawn --verify` named, still reading: no verdict.
        let mut m = crate::model::Task::new("a member", "t-1");
        crate::verification::write(&mut m, &[crate::verification::Pass::opened(None, None)]);
        store.save_task(&m).unwrap();
        opened("cpd-8", "2026-10-01T10:00:00Z");
        assert!(crate::verification::name_seat(&store, "t-1", "cpd-8"));
        // A record from before the pane's start was written on it.
        verified_by(&store, "t-2", "cpd-9", true);
        opened("cpd-9", "2000-01-01T00:00:00Z");
        // And a Verify row from before `wsp-188`.
        let mut row = crate::model::Task::new("Verify t-3", "t-4");
        row.parent = Some("t-3".into());
        row.tags = vec![crate::verification::VERIFY_TAG.into()];
        crate::model::set_section_in(&mut row.body, "Overview", "wsp spawned you when t-3 landed");
        crate::model::set_section_in(&mut row.body, "Log", "- 2026-10-01T10:00:00Z claimed by pane cpd-10 · spawned at opus/high");
        store.save_task(&row).unwrap();
        opened("cpd-10", "2026-10-01T09:59:00Z");

        for (pane, member) in [("cpd-8", "t-1"), ("cpd-9", "t-2"), ("cpd-10", "t-3")] {
            assert_eq!(take(&store, "core", pane, pane).expect_err(pane).member, member);
        }
        for pane in ["cpd-8", "cpd-9", "cpd-10"] {
            opened(pane, "2099-01-01T00:00:00Z");
            assert_eq!(ever_verified(&store, "", pane), None, "{pane} is a later pane");
            take(&store, "core", pane, pane).unwrap_or_else(|v| panic!("{}", v.refusal("core")));
        }
    }

    /// "Ever" reaches past the live rows: a member archived after its verdict,
    /// and a Verify row from before `wsp-188` whose claim was released.
    #[test]
    fn an_archived_member_and_a_released_verify_row_still_bar_their_panes() {
        let (_env, store) = store("ever");
        verified_by(&store, "t-1", "cpd-9", true);
        let archived = store.find_task("t-1").unwrap();
        store.archive_task(&archived).unwrap();

        let mut row = crate::model::Task::new("Verify t-2", "t-3");
        row.parent = Some("t-2".into());
        row.tags = vec![crate::verification::VERIFY_TAG.into()];
        crate::model::set_section_in(&mut row.body, "Overview", "wsp spawned you when t-2 landed");
        crate::model::set_section_in(
            &mut row.body,
            "Log",
            "- 2026-10-01T10:00:00Z claimed by pane cpd-10 · spawned at opus/high\n\
             - 2026-10-01T10:20:00Z released after 20m\n\
             - 2026-10-01T10:30:00Z claimed by pane cpd-11 · spawned at opus/high",
        );
        store.save_task(&row).unwrap();

        assert_eq!(take(&store, "core", "cpd-9", "cpd-9").expect_err("archived").member, "t-1");
        assert_eq!(take(&store, "core", "cpd-10", "cpd-10").expect_err("released").member, "t-2");
        assert_eq!(take(&store, "core", "cpd-11", "cpd-11").expect_err("last").member, "t-2");
        assert!(store.governors().is_empty());
    }

    /// `wsp-216`. `wsp-acceptance-fixes` closed with a failed reseat's claim
    /// on its record, and `wsp govern wsp-acceptance-fixes` read "a successor
    /// is being seated - do not reseat by hand" for a week about a done list.
    /// A done list's empty post says nobody is coming; stood down, it says so.
    #[test]
    fn a_done_lists_empty_post_does_not_promise_a_successor() {
        let (_env, store) = store("done-post");
        store.set_governor(
            "run",
            json!({ "reseating": "2026-10-06T13:16:42Z", "reseating_failed": "2026-10-06T13:16:55Z", "unseated": 1 }),
        );
        let mut w = crate::model::Worklist::new("run", "run");
        w.set_status(crate::model::WorklistStatus::Running);
        store.save_worklist(&w).unwrap();
        let read = |store: &Store| {
            let governors = store.governors();
            let slot = slots(&governors).into_iter().find(|s| s.scope == "run").expect("a slot");
            who_is_in(store, &governors, &slot)
        };
        assert!(read(&store).starts_with("empty · the reseat failed, and wsp tries again after "), "{}", read(&store));
        store.edit_governor("run", |rec| {
            rec["reseating"] = json!("2026-10-06T13:40:00Z");
            true
        });
        assert!(read(&store).contains("a successor is being seated"), "running, a retry is a successor");

        w.set_status(crate::model::WorklistStatus::Done);
        store.save_worklist(&w).unwrap();
        assert_eq!(read(&store), "empty · the list is done, so nobody is coming");

        mark_stood_down(&store, "run");
        assert!(read(&store).starts_with("stood down at "), "{}", read(&store));
    }

    /// `wsp-216`: the walk for one row is its running list, then the seat whose
    /// work order started it while that is filled, then its project's — and a
    /// run that starts the row afterwards makes it the run's.
    #[test]
    fn a_rows_walk_is_its_list_then_its_starter_then_its_project() {
        let g = seated(&[("robustness", "w1"), ("proc", "w4"), ("batch", "w7")]);
        let mut t = crate::model::Task::new("a row", "t-1");
        t.project = Some("data".into());
        t.log("claimed by pane w9:p1 · spawned at opus/high");
        t.log(&format!("{ORDERED_BY}proc · w9:p1"));
        let walk = |g: &BTreeMap<String, Value>, list: Option<&str>, t: &crate::model::Task| {
            seat_for_task(g, &tree(), list, t, t.project.as_deref(), None).map(|s| s.scope)
        };
        assert_eq!(walk(&g, None, &t).as_deref(), Some("proc"), "the starter, before data's walk");
        assert_eq!(walk(&g, Some("batch"), &t).as_deref(), Some("batch"), "a running list first");

        let empty = seated(&[("robustness", "w1")]);
        assert_eq!(walk(&empty, None, &t).as_deref(), Some("robustness"), "a starter nobody is in routes nothing");

        t.log(&format!("{} batch group 1", crate::cycle::STARTED_BY));
        assert_eq!(started_by(&t), None, "a run started it since, so it is the run's");
        assert_eq!(walk(&g, None, &t).as_deref(), Some("robustness"));
    }
}

/// Moved from `cycle`'s tests (wsp-543): they call seats code, above the engine.
#[cfg(test)]
mod from_cycle {
    use crate::cycle::*;
    use crate::cycle::tests::*;
    use crate::model::{Status, Task, WorklistStatus};
    use crate::store::Store;
    use crate::util;

    /// `wsp-216`, the governor's rule: a member's ask waits on its list's post
    /// while a successor is on the way, and goes to the project's seat once
    /// nobody is coming.
    #[test]
    fn a_members_ask_waits_on_a_post_being_reseated_and_goes_up_once_nobody_is_coming() {
        crate::cycle::install_seats(&crate::cmd_spawn::Fleet);
        let (_env, store) = scratch("ask-route");
        let mut m = Task::new("m-1", "m-1");
        m.project = Some("p".into());
        m.set_status(Status::Doing);
        store.save_task(&m).unwrap();
        list(&store, &[(&["m-1"], "claude")]);
        seated(&store, "p", "cpd-340");
        let ask = |store: &Store| crate::cmd_govern::answering_seat(store, &store.find_task("m-1").unwrap());

        // Its governor died and the reconciler has claimed the reseat.
        store.set_governor(
            "run",
            serde_json::json!({ "vacated": util::now_iso(), "last": { "workspace": "cpd-7" }, "reseating": util::now_iso() }),
        );
        let s = ask(&store).expect("a seat answers");
        assert_eq!((s.scope.as_str(), s.vacant), ("run", true), "it waits on the list's post, empty and being filled");

        // Not yet claimed: the reconciler has counted the vacancy, and is coming.
        store.set_governor("run", serde_json::json!({ "unseated": 1 }));
        assert_eq!(ask(&store).map(|s| s.scope).as_deref(), Some("run"));

        // The reseat failed and backed off: nobody is coming.
        a_failed_reseat(&store, "run");
        let s = ask(&store).expect("a seat answers");
        assert_eq!((s.scope.as_str(), s.vacant), ("p", false), "the project's seat, which is somebody");
        let now = store.worklist("run").unwrap();
        assert!(nobody_coming(&store, "run").is_some_and(|why| why.starts_with("its reseat failed")));
        assert!(!hand_it_to_the_governor(&store, &now, "a verdict"), "nor does the run's own tell wait there");

        // Retried: a claim after the failure is a successor on the way again.
        store.edit_governor("run", |rec| {
            rec["reseating"] = serde_json::json!("2026-10-06T13:40:00Z");
            true
        });
        assert_eq!(ask(&store).map(|s| s.scope).as_deref(), Some("run"));

        // Stood down, and done: nobody, and the list is not a running one.
        crate::cmd_govern::mark_stood_down(&store, "run");
        assert_eq!(ask(&store).map(|s| s.scope).as_deref(), Some("p"));
        let mut w = store.worklist("run").unwrap();
        w.set_status(WorklistStatus::Done);
        store.save_worklist(&w).unwrap();
        store.edit_governor("run", |rec| rec.as_object_mut().is_some_and(|o| o.remove(crate::governors::STOOD_DOWN).is_some()));
        assert_eq!(ask(&store).map(|s| s.scope).as_deref(), Some("p"), "a done list answers for nothing");
    }
}

/// Moved from `repair`'s tests (wsp-543): they call seats code, above the engine.
#[cfg(test)]
mod from_repair {
    use crate::repair::tests::*;
    use crate::cmd_govern;
    use crate::place::State;

    /// **`wsp-036`: a governor reseat goes through the Host `wsp spawn` does.**
    /// retro-2's governor was reseated in cpd-241 by the daemon under
    /// `WSP_HOST=manager`, and the manager neither journalled it nor listed it
    /// to `wip`: `cmd_spawn::reseat` started the successor on the in-process
    /// host whatever `WSP_HOST` said. Here the reconciler's pass finds a
    /// running list with nobody in its seat and claims it, then the verb it
    /// launches (`wsp govern run --reseat`) runs under a loopback manager: the
    /// manager forks the seat (its `seat.spawn`, under the row's key), runs it,
    /// and `wip`'s census reads it from the manager.
    #[test]
    fn a_governor_reseat_under_the_manager_is_its_seat_spawn_and_reads_in_wips_census() {
        crate::cycle::install_seats(&crate::cmd_spawn::Fleet);
        let (env, store) = in_flight("reseat-mgr");
        let _inproc = Inproc;
        // The member's project gives the list's governor a root to stand in.
        repo(&env, &store);
        let mut t = store.find_task("m-1").unwrap();
        t.project = Some("p".into());
        store.save_task(&t).unwrap();

        let exec = env.path("x");
        std::fs::create_dir_all(&exec).unwrap();
        let sup = env.path("sup");
        wsp_testkit::script(&sup, &FAKE_SUP.replace("__OWNER__", &std::process::id().to_string()));
        let mut cfg = wsp_manager::Config::new(&exec, "test-host");
        cfg.port = 0;
        cfg.sup = Some(sup);
        let m = wsp_manager::Manager::start(cfg).expect("the manager starts on loopback");
        let token = std::fs::read_to_string(exec.join(wsp_manager::TOKEN_FILE)).unwrap();
        let local = crate::manager::Local {
            host: "test-host".into(),
            addr: std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST),
            port: m.addrs()[0].port(),
            exec_dir: exec.clone(),
        };
        crate::manager::write_record(&store.state, &local, token.trim()).unwrap();
        std::env::set_var(wsp_wire::host_tcp::ENV, "manager");

        // The daemon's pass: claimed, and the reseat launched.
        a_pass(&store, &Fake::empty());
        assert_eq!(reseated(), vec!["run".to_string()]);
        // Claude Code's hook, played: claude takes its order in argv and is
        // ready when a turn runs, which under the manager its hook posts as
        // the seat's turn begun, at the epoch the manager started it under
        // (wsp-038; `wait_ready` hears it as an event, wsp-037). Posted once
        // the agent is on the seat's record: its epoch then is the agent's,
        // not that of the shell `open` put there first.
        let done = std::sync::atomic::AtomicBool::new(false);
        let dial = wsp_host::hooks::Dial::Manager { addr: m.addrs()[0], token_file: exec.join(wsp_manager::TOKEN_FILE) };
        let code = std::thread::scope(|s| {
            s.spawn(|| {
                let seats = store.state.join(crate::place_compound::SEATS);
                let mut posted = std::collections::BTreeSet::new();
                while !done.load(std::sync::atomic::Ordering::SeqCst) {
                    for dir in std::fs::read_dir(&seats).into_iter().flatten().flatten().map(|e| e.path()) {
                        let rec: serde_json::Value = std::fs::read_to_string(dir.join("seat.json")).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
                        let seat = dir.file_name().unwrap_or_default().to_string_lossy().to_string();
                        let Some(epoch) = m.seats().into_iter().find(|r| r.seat.0 == seat).map(|r| r.epoch) else { continue };
                        if rec.get("agent").is_some() && !posted.contains(&(seat.clone(), epoch.0)) {
                            let payload = serde_json::json!({ "session_id": format!("sess-{seat}") });
                            // Posted again on the next round until the manager takes it.
                            if let wsp_host::hooks::Sent::Taken(_) = wsp_host::hooks::report(&dial, &seat, epoch, "UserPromptSubmit", &payload) {
                                posted.insert((seat, epoch.0));
                            }
                        }
                    }
                    std::thread::sleep(std::time::Duration::from_millis(200));
                }
            });
            // What it launched, run here (a test's `launch` starts nothing).
            let code = crate::cmd_govern::govern(&store, &crate::base::args::Args::synth("govern", &["run"], &[("reseat", "true")]));
            done.store(true, std::sync::atomic::Ordering::SeqCst);
            code
        });
        let said = || {
            let read = |p: std::path::PathBuf| std::fs::read_to_string(p).unwrap_or_default();
            format!("cycle.log:\n{}\nmanager.log:\n{}", read(store.state_file("cycle.log")), read(m.log_path()))
        };
        assert_eq!(code, 0, "the reseat seated a successor: {}", said());
        let seat = store.governors()["run"]["pane"].as_str().unwrap_or_default().to_string();
        assert!(!seat.is_empty(), "the seat is on the record: {:?}", store.governors()["run"]);

        // The manager took the seat.spawn and forked it: it runs the seat.
        let spawns = std::fs::read_to_string(exec.join(wsp_manager::seats::RUN_DIR).join("spawns")).unwrap_or_default();
        assert!(spawns.lines().any(|l| l.starts_with(&format!("{seat} "))), "the manager forked {seat}: {spawns:?}");
        assert!(m.seats().iter().any(|s| s.seat.0 == seat), "the manager runs {seat}: {:?}", m.seats());
        // And `wip`'s census, which asks the manager, reads it. The census
        // gives a manager `SILENT` (1 s) to answer and reads it silent past
        // that, which a loaded machine overruns: asked again until the
        // manager is heard (bounded generously, as wsp-114's waits are), and
        // only a heard census is held to having the seat.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(120);
        let reading = loop {
            let reading = wsp_wire::host_tcp::census(&store.state, env!("CARGO_PKG_VERSION"));
            if reading.heard() {
                break reading;
            }
            assert!(std::time::Instant::now() < deadline, "wip's census never heard the manager within 120s");
        };
        assert!(reading.rows.contains_key(&seat), "wip's census reads {seat}: {:?}", reading.rows.keys().collect::<Vec<_>>());

        // The seat ended through the manager, as `wsp despawn` would.
        let place = crate::place_compound::Compound::chosen(env!("CARGO_PKG_VERSION")).unwrap();
        let _ = crate::place::Place::stop(&place, &crate::place::Seat::new(&seat));
        m.stop();
    }

    /// **And filling the seat is what lifts it**, which is the only undo there is and
    /// the reason the marker lives on the record rather than in a file of decisions:
    /// a seat somebody is *in* has already answered the question, so `take` replacing
    /// the record drops the sentence, and the next death is an ordinary vacancy.
    #[test]
    fn taking_a_stood_down_seat_lifts_the_decision_so_the_next_death_is_ordinary() {
        crate::cycle::install_seats(&crate::cmd_spawn::Fleet);
        let (_env, store) = in_flight("seat-stood-retake");
        seated(&store, "run", "w1", "cpd-1", "", "");
        cmd_govern::mark_stood_down(&store, "run");
        assert!(crate::governors::stood_at(&store.governors(), "run").is_some());

        // A person filling it by hand, which is `wsp govern` in the seat's own pane.
        cmd_govern::take(&store, "run", "w1", "cpd-1").unwrap();
        assert!(
            crate::governors::stood_at(&store.governors(), "run").is_none(),
            "a seat somebody is in is not a stood-down seat: {:?}",
            store.governors()["run"]
        );

        cmd_govern::vacate(&store, "run");
        let gone = Fake::new(&[("cpd-1", Some(State::Gone))]);
        a_pass(&store, &gone);
        a_pass(&store, &gone);
        assert_eq!(reseated(), vec!["run".to_string()], "so a dead governor is repaired again");
        let _ = std::fs::remove_dir_all(&store.root);
    }
}

/// Moved from `cmd_message`'s tests (wsp-543): they call seats code, above the engine.
#[cfg(test)]
mod from_cmd_message {
    use crate::cmd_message::*;
    use crate::cmd_message::tests::*;
    use crate::message::{self, About, Landed, Message, Party};
    use crate::store::Store;
    use crate::util::{self};

    /// `wsp-230`. A barrier check holds no task, so it asks about the list it
    /// is checking: the question reaches that list's governor, naming the
    /// barrier, and the answer is written on the list's log — the one durable
    /// home a seat with no row has — before it is taken back to the asker.
    #[test]
    fn a_check_asks_about_its_list_and_the_governor_is_asked_and_the_answer_lands_on_the_list() {
        crate::cycle::install_seats(&crate::cmd_spawn::Fleet);
        let _env = util::isolated("ask-list");
        let store = scratch("ask-list");
        let mut w = crate::model::Worklist::new("run", "r");
        w.set_groups(&[crate::model::Group { members: vec!["m-1".into()], ..Default::default() }]);
        store.save_worklist(&w).unwrap();
        store.set_governor("run", serde_json::json!({ "workspace": "w1", "pane": "w1:p1" }));

        // The check's own seat, which is who is waiting: said here rather than
        // inherited from whatever seat runs the suite.
        std::env::set_var(crate::base::seat::SEAT_ENV, "cpd-77");
        let args = crate::base::args::Args::synth("ask", &["run", "does group 1 own the chrome?"], &[("group", "1")]);
        let code = ask(&store, &args);
        std::env::remove_var(crate::base::seat::SEAT_ENV);
        assert_eq!(code, 0, "a worklist is somewhere for the answer to live");
        let q = message::open_questions(&store).pop().expect("the question");
        assert_eq!(q.about, About::Group { scope: "run".into(), group: 1 });
        let spooled = std::fs::read_to_string(store.state.join("watches.json")).unwrap_or_default();
        assert!(spooled.contains("barrier 1 of run") && spooled.contains(&q.id), "held for the run's seat: {spooled}");

        let closed = message::answer(&store, &q.id, &Party::seat("run"), "yes, all of it").unwrap();
        assert_eq!(closed.landed, Landed::List("run".into()));
        let log = store.worklist("run").unwrap().section("Log").unwrap_or_default();
        assert!(log.contains("answered by") && log.contains("yes, all of it"), "{log}");
        assert!(wire(&closed).contains("the run list's log"), "{}", wire(&closed));
    }

    #[test]
    fn ask_with_choices_raises_a_question_that_carries_them() {
        crate::cycle::install_seats(&crate::cmd_spawn::Fleet);
        let env = util::isolated("ask-choices");
        let store = scratch("ask-choices");
        task(&store, "lone-1");
        // An asker has to be somewhere, and this agent's own seat is not it.
        std::env::set_var(crate::base::seat::SEAT_ENV, "cpd-893");
        let file = env.path("choices.json");
        std::fs::write(&file, two_questions().to_string()).unwrap();
        let f = file.to_string_lossy().to_string();

        let bad = env.path("bad.json");
        std::fs::write(&bad, r#"{"kind":"poll"}"#).unwrap();
        let bad = bad.to_string_lossy().to_string();
        let n = |store: &Store| message::all(store).len();
        // (what, flags, the sentence typed, the exit)
        for (what, flags, typed, code) in [
            ("a file that is not there", vec![("person", ""), ("choices", "/nonexistent/c.json")], "", 2),
            ("a file that is not JSON", vec![("person", ""), ("choices", "/dev/null")], "", 2),
            ("a kind it does not know", vec![("person", ""), ("choices", bad.as_str())], "", 2),
        ] {
            let before = n(&store);
            assert_eq!(ask(&store, &crate::base::args::Args::synth("ask", &["lone-1", typed], &flags)), code, "{what}");
            assert_eq!(n(&store), before, "{what}: nothing was raised");
        }

        // Without a sentence the questions are it, and the choices ride along.
        assert_eq!(ask(&store, &crate::base::args::Args::synth("ask", &["lone-1"], &[("person", ""), ("choices", f.as_str())])), 0);
        let q = message::all(&store).pop().expect("raised");
        assert_eq!(q.text, "Which figure is the headline? Which views show the split?");
        assert!(q.for_person);
        let j = q.to_json();
        assert_eq!(j["choices"]["kind"], "ask");
        assert_eq!(j["choices"]["via"], "ask", "raised from the CLI");
        assert_eq!(j["choices"]["questions"][1]["multi"], true);
        assert_eq!(item_json(&store, &q)["choices"], j["choices"], "yours --json prints them");
        assert_eq!(q.caption().text.chars().count() < 60, true, "the caption rule is unchanged: {:?}", q.caption());

        // Choices are the person's: a question a seat answers takes none.
        let mut w = crate::model::Worklist::new("ux-next", "r");
        w.set_groups(&[crate::model::Group { members: vec!["lone-1".into()], ..Default::default() }]);
        w.set_status(crate::model::WorklistStatus::Running);
        store.save_worklist(&w).unwrap();
        store.set_governor("ux-next", serde_json::json!({ "workspace": "w1", "pane": "w1:p1" }));
        let before = n(&store);
        let code = ask(&store, &crate::base::args::Args::synth("ask", &["lone-1", "pick"], &[("choices", f.as_str())]));
        assert_eq!((code, n(&store)), (2, before), "a seat's question takes no choices");

        // A sentence of its own stands, and a question without choices says null.
        assert_eq!(
            ask(&store, &crate::base::args::Args::synth("ask", &["lone-1", "pick one"], &[("person", ""), ("choices", f.as_str())])),
            0
        );
        assert_eq!(message::all(&store).pop().unwrap().text, "pick one");
        assert_eq!(ask(&store, &crate::base::args::Args::synth("ask", &["lone-1", "no options here"], &[("person", "")])), 0);
        let plain = message::all(&store).pop().unwrap();
        assert!(plain.choices.is_none() && plain.to_json()["choices"].is_null());
        std::env::remove_var(crate::base::seat::SEAT_ENV);
    }

    /// `wsp-275`'s done-when, at the verb: a plain ask on a member of a running
    /// list goes to the list's governor and is not the person's; `--person`, and
    /// a plain ask on a row no seat answers for, are — in `wsp yours` and in
    /// `wsp flag --person` alike, because the flight view's badge is one count.
    /// And `for` names the route on all three, where compound-490's plain ask
    /// to ux-next read `for: null` and the two verbs disagreed about it.
    #[test]
    fn every_ask_names_whose_answer_it_waits_on_and_yours_and_flag_person_agree() {
        crate::cycle::install_seats(&crate::cmd_spawn::Fleet);
        let _env = util::isolated("ask-route");
        let store = scratch("ask-route");
        task(&store, "m-1");
        task(&store, "lone-1");
        let mut w = crate::model::Worklist::new("ux-next", "r");
        w.set_groups(&[crate::model::Group { members: vec!["m-1".into()], ..Default::default() }]);
        w.set_status(crate::model::WorklistStatus::Running);
        store.save_worklist(&w).unwrap();
        store.set_governor("ux-next", serde_json::json!({ "workspace": "w1", "pane": "w1:p1" }));

        std::env::set_var(crate::base::seat::SEAT_ENV, "cpd-893");
        let asked = |id: &str, text: &str, flags: &[(&str, &str)]| -> String {
            let before: Vec<String> = message::all(&store).into_iter().map(|m| m.id).collect();
            assert_eq!(ask(&store, &crate::base::args::Args::synth("ask", &[id, text], flags)), 0);
            message::all(&store).into_iter().map(|m| m.id).find(|m| !before.contains(m)).expect("a new question")
        };
        let governed = asked("m-1", "could you paste the panic?", &[]);
        let persons = asked("m-1", "keep the bump?", &[("person", "")]);
        let lone = asked("lone-1", "which crate?", &[]);
        std::env::remove_var(crate::base::seat::SEAT_ENV);

        let route = |id: &str| store.message(id).unwrap().to_json()["for"].clone();
        assert_eq!(route(&governed), serde_json::json!({ "seat": "ux-next" }), "the list's governor answers it");
        assert_eq!(route(&persons), "person");
        assert_eq!(route(&lone), "person", "no seat answers for lone-1, so the person does");
        assert!(store.message(&governed).unwrap().handed_to("ux-next"), "and the seat was handed it");

        let ids = |v: Vec<Message>| -> Vec<String> {
            let mut v: Vec<String> = v.into_iter().map(|m| m.id).collect();
            v.sort();
            v
        };
        let mut want = vec![persons.clone(), lone.clone()];
        want.sort();
        assert_eq!(ids(yours_in(&store, None)), want, "yours: the person's two and not the governor's");
        assert_eq!(ids(message::raised_to_the_person(&store)), want, "flag --person: the same ids");
    }
}

/// Moved from `legs`'s tests (wsp-543): they call seats code, above the engine.
#[cfg(test)]
mod from_legs {
    use crate::legs::*;
    use crate::legs::tests::*;

    /// `wsp-011`: a running leg whose seat is gone goes back to pending by
    /// `wsp leg reset`, for the person, the primary or the row's governor; a
    /// seat bound to a row and another project's governor are refused, and the
    /// why is on the row's log.
    #[test]
    fn a_running_leg_whose_seat_is_gone_is_reset_by_the_person_or_the_rows_governor_only() {
        crate::cycle::install_seats(&crate::cmd_spawn::Fleet);
        let (env, store) = scratch("reset");
        let order = env.home().join("order.md");
        std::fs::write(&order, "do it").unwrap();
        let order = order.to_string_lossy().to_string();
        let go = |line: &[&str], pane: Option<&str>| run(&store, &parse(line), pane);
        assert_eq!(go(&["leg", "add", "m-1", "build", "--order", &order], None), 0);
        assert_eq!(go(&["leg", "add", "m-1", "finish", "--order", &order], None), 0);
        let mut t = store.find_task("m-1").unwrap();
        t.project = Some("p".into());
        let mut ls = legs(&t);
        ls[0].state = State::Done;
        ls[1].state = State::Running;
        ls[1].pane = Some("cpd-gone-011".into());
        ls[1].started = Some("2026-11-17T06:00:00Z".into());
        write(&mut t, &ls);
        store.save_task(&t).unwrap();
        store.set_binding("cpd-5", serde_json::json!({ "task_id": "m-2", "pane_id": "cpd-5" }));
        store.set_governor("other", serde_json::json!({ "workspace": "cpd-8", "pane": "cpd-8" }));
        store.set_governor("p", serde_json::json!({ "workspace": "cpd-9", "pane": "cpd-9" }));

        let reset = |pane: Option<&str>| go(&["leg", "reset", "m-1", "finish", "its", "seat", "closed", "as", "a", "member"], pane);
        assert_eq!(reset(Some("cpd-5")), 1, "a seat bound to a row resets no leg");
        assert_eq!(reset(Some("cpd-8")), 1, "another project's governor is refused");
        assert_eq!(go(&["leg", "reset", "m-1", "finish"], Some("cpd-9")), 1, "a reset takes the reason");
        assert_eq!(legs(&store.find_task("m-1").unwrap())[1].state, State::Running, "a refusal changes nothing");

        assert_eq!(reset(Some("cpd-9")), 0, "the row's governor resets it");
        let t = store.find_task("m-1").unwrap();
        let l = legs(&t)[1].clone();
        assert_eq!((l.state, l.pane, l.started), (State::Pending, None, None));
        assert!(t.section("Log").unwrap().contains("leg finish reset by hand: its seat closed as a member"));

        // Pending now, so a second reset — by the person — is refused.
        assert_eq!(reset(None), 1);
        assert_eq!(go(&["leg", "reset", "m-1", "build", "why"], None), 1, "a done leg is not reset");
    }
}

/// Moved from `verification`'s tests (wsp-543): they call seats code, above the engine.
#[cfg(test)]
mod from_verification {
    use crate::verification::tests::*;

    /// And a row on no list raises a hand instead, so it never stops silently.
    #[test]
    fn a_send_back_at_the_leg_cap_on_no_list_raises_a_hand() {
        crate::cycle::install_seats(&crate::cmd_spawn::Fleet);
        let (_env, store) = scratch("cap-flag");
        at_the_leg_cap(&store, "m-1");
        let _ = crate::cycle::tests::TOLD.with(|t| t.borrow_mut().drain(..).count());
        sent_back_by_check(&store, "m-1", "a step failed");
        assert!(crate::cycle::tests::TOLD.with(|t| t.borrow().is_empty()), "no list, no governor");
        let hands: Vec<_> = crate::message::raised(&store).into_iter().filter(|m| m.about.task() == Some("m-1")).collect();
        assert_eq!(hands.len(), 1, "{hands:?}");
        assert!(hands[0].text.contains("8-leg cap") && hands[0].text.contains("a step failed"), "{}", hands[0].text);
        sent_back_by_check(&store, "m-1", "a step failed");
        assert_eq!(crate::message::raised(&store).into_iter().filter(|m| m.about.task() == Some("m-1")).count(), 1, "once");
    }
}

/// `wsp-1128`: the verbs a governor is given on its own list's rows, asked by a
/// seat that came to govern through a handover.
#[cfg(test)]
mod from_handover {
    use crate::base::args::Args;
    use crate::legs::tests::{parse, scratch};
    use crate::model::{Group, Task, Worklist, WorklistStatus};
    use crate::store::Store;

    /// A running list standing at its second group, the first passed.
    fn list(store: &Store, id: &str, first: &str, second: &[&str]) {
        for m in std::iter::once(first).chain(second.iter().copied()) {
            if store.find_task(m).is_none() {
                let mut t = Task::new(&format!("row {m}"), m);
                t.body = "## Overview\nthe work\n\n## Log\n".into();
                store.save_task(&t).unwrap();
            }
        }
        let mut w = Worklist::new(id, id);
        w.set_groups(&[
            Group { members: vec![first.into()], verdict: "2026-11-26T05:00:00Z passed".into(), ..Group::default() },
            Group { members: second.iter().map(|m| m.to_string()).collect(), ..Group::default() },
        ]);
        w.set_status(WorklistStatus::Running);
        store.save_worklist(&w).unwrap();
    }

    /// The successor a group change seats (`wsp-828`'s night on crate-split,
    /// cpd-958) is a spawned seat, and `wsp-1036`'s fold had bound its pane to a
    /// member of the run. Read as that row's seat it was refused `wsp leg add`,
    /// `wsp worklist cut` and `wsp despawn` on its own list; read as the
    /// governor it is now it is let through on its own list's rows, and still
    /// refused on another list's.
    #[test]
    fn a_seat_seated_by_handover_acts_on_its_own_lists_rows_and_not_on_another_lists() {
        crate::cycle::install_seats(&crate::cmd_spawn::Fleet);
        let (env, store) = scratch("handover");
        list(&store, "run", "m-0", &["m-1", "m-3"]);
        list(&store, "other", "o-0", &["m-2", "o-3"]);

        // The handover, as `rotate_as` makes it: the predecessor holds the
        // seat, the record names both ends, and the slot moves to the successor.
        let (old, new) = ("cpd-900", "cpd-958");
        crate::cmd_govern::take(&store, "run", old, old).unwrap();
        store.set_handover("run", serde_json::json!({ "from": old, "to": new, "since": "2026-11-26T05:39:00Z" }));
        crate::cmd_govern::take(&store, "run", new, new).unwrap();
        assert_eq!(crate::room::governs_now(&store, new).as_deref(), Some("run"), "the successor governs run now");
        assert_eq!(crate::room::governs_now(&store, old), None, "and the predecessor nothing");
        // What the fold left: the successor's pane bound to a member row.
        store.set_binding(new, serde_json::json!({ "task_id": "m-3", "pane_id": new }));
        let governs = crate::room::governs_now(&store, new);

        // `wsp leg add`.
        let order = env.home().join("order.md");
        std::fs::write(&order, "Build it.").unwrap();
        let order = order.to_string_lossy().to_string();
        let add = |row: &str| crate::legs::run(&store, &parse(&["leg", "add", row, "build", "--order", &order]), Some(new));
        assert_eq!(add("m-1"), 0, "a leg on its own list's row");
        assert_eq!(crate::legs::legs(&store.find_task("m-1").unwrap()).len(), 1);
        assert_eq!(add("m-2"), 1, "no leg on another list's row");
        assert!(crate::legs::legs(&store.find_task("m-2").unwrap()).is_empty(), "nothing was written");

        // `wsp worklist cut`, told of the seat what `cut_verb` reads off it.
        let (here, scope) = crate::cmd_worklist::cut_caller(&store, Some(new));
        assert_eq!(scope.as_deref(), Some("run"));
        let cut = |list: &str, row: &str| {
            let args = Args::synth("worklist", &["cut", list, row], &[("why", "it waits on a lock nobody holds")]);
            crate::cmd_worklist::cut_by(&store, &args, &here, scope.clone())
        };
        assert_eq!(cut("other", "m-2"), 1, "no cut from another list");
        assert_eq!(store.worklist("other").unwrap().groups().len(), 2, "other is as it was");
        assert_eq!(cut("run", "m-1"), 0, "a cut from its own list");
        assert_eq!(store.worklist("run").unwrap().groups().len(), 3, "run has the cut group");

        // `wsp despawn` of an idle leg seat, as a spawned seat asks it.
        store.set_binding("cpd-961", serde_json::json!({ "task_id": "m-1", "pane_id": "cpd-961" }));
        store.set_binding("cpd-962", serde_json::json!({ "task_id": "m-2", "pane_id": "cpd-962" }));
        let despawn = |seat: &str, row: &str| {
            crate::cmd_role::gate_despawn(&store, &Args::synth("despawn", &[row], &[]), (Some(new), governs.as_deref(), true), seat, Some(row))
        };
        assert!(despawn("cpd-961", "m-1").is_ok(), "the seat of a row on its own list");
        assert_eq!(despawn("cpd-962", "m-2"), Err(2), "not the seat of another list's row");
    }

    /// A barrier `hold` sets the list `held`, and a held list has no place
    /// among the running ones. Its governor still gives its members rework
    /// legs (the verdict on `wsp-1128` at 494f7d2e: `covers_row` read only
    /// the running lists and refused it "cpd-958 governs run, and m-1 is not
    /// on it"), and still none to another list's rows.
    #[test]
    fn a_governor_gives_legs_to_its_own_held_lists_members_and_not_to_another_lists() {
        crate::cycle::install_seats(&crate::cmd_spawn::Fleet);
        let (env, store) = scratch("held");
        list(&store, "run", "m-0", &["m-1", "m-3"]);
        list(&store, "other", "o-0", &["m-2", "o-3"]);
        let mut w = store.worklist("run").unwrap();
        w.set_status(WorklistStatus::Held);
        store.save_worklist(&w).unwrap();
        crate::cmd_govern::take(&store, "run", "cpd-958", "cpd-958").unwrap();
        assert_eq!(crate::room::governs_by_name(&store, "cpd-958").as_deref(), Some("run"));

        let order = env.home().join("order.md");
        std::fs::write(&order, "Rework it.").unwrap();
        let order = order.to_string_lossy().to_string();
        let add = |row: &str| crate::legs::run(&store, &parse(&["leg", "add", row, "rework", "--order", &order]), Some("cpd-958"));
        assert_eq!(add("m-1"), 0, "a rework leg on its own held list's member");
        assert_eq!(crate::legs::legs(&store.find_task("m-1").unwrap()).len(), 1);
        assert_eq!(add("m-2"), 1, "no leg on another list's row");
        assert!(crate::legs::legs(&store.find_task("m-2").unwrap()).is_empty(), "nothing was written");
    }

    /// `wsp-777`: `worklist hold` left a parked, seated member that its own
    /// governor was refused ending, as "on no row of a list".
    #[test]
    fn a_governor_ends_the_seat_of_its_held_lists_parked_member_and_not_of_a_row_on_no_list() {
        crate::cycle::install_seats(&crate::cmd_spawn::Fleet);
        let (_env, store) = scratch("held-despawn");
        list(&store, "run", "m-0", &["m-1"]);
        list(&store, "other", "o-0", &["m-2"]);
        store.save_task(&Task::new("on no list", "x-1")).unwrap();
        let mut m = store.find_task("m-1").unwrap();
        m.set_status(crate::model::Status::Parked);
        store.save_task(&m).unwrap();
        crate::cmd_govern::take(&store, "run", "cpd-958", "cpd-958").unwrap();
        for (seat, row) in [("cpd-961", "m-1"), ("cpd-962", "m-2"), ("cpd-963", "x-1")] {
            store.set_binding(seat, serde_json::json!({ "task_id": row, "pane_id": seat }));
        }
        let despawn = |seat: &str, row: &str| {
            let args = Args::synth("despawn", &[row], &[]);
            crate::cmd_role::gate_despawn(&store, &args, (Some("cpd-958"), Some("run"), true), seat, Some(row))
        };
        for status in [WorklistStatus::Held, WorklistStatus::Parked] {
            for id in ["run", "other"] {
                let mut w = store.worklist(id).unwrap();
                w.set_status(status);
                store.save_worklist(&w).unwrap();
            }
            assert!(despawn("cpd-961", "m-1").is_ok(), "its own stopped list's parked member");
            assert_eq!(despawn("cpd-962", "m-2"), Err(2), "not another list's");
            assert_eq!(despawn("cpd-963", "x-1"), Err(2), "not a row on no list");
        }
    }
}
