//! Where a worklist is up to, and the two readings of "finished".
//!
//! Nothing here is stored. A worklist's file holds one piece of state —
//! `status`, `draft | running | held | done` — because that is a *decision*
//! somebody takes: to start it, to stop starting things, to be finished with
//! it. **Where the run is up to is derived and never written**: the position is
//! the first group whose barrier nobody has passed, and what is holding that
//! group is computed from the tasks and from git every time it is asked for.
//! The evidence is the `batch` handbook, whose written table of where the night
//! had got to disagreed with what was actually happening inside the hour while
//! the membership stayed true. A status you can compute cannot go stale, and
//! this module is the computation.
//!
//! It also holds the one act in this design that *destroys* anything —
//! [`sweep`], which removes the working trees of the members a passed group
//! leaves behind. That lives here rather than beside the sweep it extends
//! because the licence and the barrier are one fact: the evidence that opens a
//! barrier is the evidence that clears the trees behind it, and two
//! computations under one `rm -rf` can disagree. The argument for it is on
//! [`sweep`], not repeated here.
//!
//! # Two readings, and they are deliberately allowed to disagree
//!
//! | | reads | costs | asked by |
//! |---|---|---|---|
//! | [`Reading::Settled`] | the task's status is `review` or closed | the store | the panel, `worklist show`, the watch deciding whether a seat may stand down |
//! | [`Reading::Landed`] | the branch is on the trunk | git, per member | the barrier |
//!
//! Both of the cheap signals a barrier could have rested on are wrong, and the
//! code should say why rather than leave the next reader to find out. **`done`
//! never arrives**: everything here sits at `review` by design, because `done`
//! is Ed's, so a barrier on `done` never opens. **`review` arrives too early**:
//! the `batch`'s costliest failure was an order saying "land it" read as
//! "finish it", leaving the commit on the task's branch where the next agent's
//! tree never saw it (`wsp-084` d1), and a barrier on `review` starts the next
//! group on a trunk missing the previous group's work — that same defect with a
//! barrier's authority behind it.
//!
//! So both readings are kept and **the disagreement is surfaced rather than
//! resolved**. "5 of 7 at review" beside a barrier that will not open *is* that
//! misreading, found by the free view in time to go and look instead of at 4am.
//! A [`Standing`] carries both answers for one member, which is where the
//! disagreement is legible; a caller drawing at 250ms asks for `Settled` and
//! never starts a process.
//!
//! # The two answers git has that the predicate as designed did not
//!
//! `cmd_checkout::ahead()` answers "what does this branch hold that the trunk
//! has not", and it answers **nothing** in three different situations: the
//! branch landed, there is no such branch, and the branch is there holding
//! nothing. The first is the only one that is finished, and the other two both
//! open a barrier on work that has not happened — the one failure a barrier
//! exists to prevent (`wsp-088` d4). So neither is left as a silent zero:
//! the branch is asked about before it is compared ([`Landing::NoBranch`]),
//! and an empty comparison is [`Landing::Nothing`], which is a reading and not
//! a verdict.
//!
//! The empty branch is not an edge case, it is **every branch between `wsp
//! spawn` and the first commit**: `wsp checkout` cuts the branch at the trunk
//! tip, so a whole group reads as landed from the moment its agents are given
//! their trees. Driven against a store and a repository of their own on
//! 2026-08-19, five spawned agents with nothing committed anywhere produced
//! `group 1 of 3 finished`, and four spawned agents produced a group of one
//! with the other four silently gone from it. Fixtures never saw it because a
//! fixture builds branches that already have commits on them.
//!
//! Both answers are genuinely ambiguous, and **the store settles both the same
//! way**. A branch is deleted with `git branch -d`, which refuses unless the
//! work is merged, so a *missing* branch is either work that landed and was
//! swept or work that never began; a branch holding nothing is either that
//! same landed work before the sweep took it, or a tree somebody is standing in
//! this minute. A landed branch and a branch cut from the trunk tip are the
//! same object, and no question put to git separates them. So a member is
//! finished only if it is also settled — nobody has finished a task whose
//! branch holds nothing and whose status is still `doing`.
//!
//! That is **one reading either side of the sweep** rather than two, which is
//! worth more than the defect it closes: a member that landed without reaching
//! `review` used to read finished while its branch stood and never-started the
//! moment the sweep deleted it. See [`Position::slipped`], which exists to
//! survive that flip.
//!
//! What it costs is that a member whose work is on the trunk holds the barrier
//! until somebody says `wsp review`. That is the narrow half of "a fact, not a
//! status anybody must remember to set": the fact still decides wherever git
//! has one, and this is exactly the state where git has none. The alternative
//! — a branch with no commits is not landed — is worse and was rejected:
//! `worklist-008` produces prose in the store and not one line of code, so its
//! branch will never hold a commit, and a predicate demanding one stalls every
//! design-only member for ever. [`Landing::NoRepo`] exists because design-only
//! work is legitimate, and this must not take that back.
//!
//! # Members that are not there
//!
//! The sweep's own judgement, reused: **absence is somebody's decision and an
//! unlanded branch is a fact.** A task that is closed is settled, because one
//! somebody finished by hand overnight must not stall the night. One moved to
//! another project changes nothing — that is the whole point of a worklist
//! referencing its members rather than owning them, and the project is looked
//! up fresh here every time so the move is simply read. One that has been
//! archived or deleted is settled *and* is named by [`dangling`], for a caller
//! to print where it cannot be missed and to write into the worklist's log.
//! It is never removed from the membership: a machine silently editing a plan
//! is the stale-plan failure with nobody left to notice it.
//!
//! # Why a module and not a method
//!
//! Free functions over `&Store` and a `&Worklist`, beside the record rather
//! than on it. A position is not an entity: it is computation over the store
//! and over git, it is derived and never written, and hung off `Worklist` it
//! would look exactly like a field somebody could set.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;

use crate::cmd_checkout;
use crate::cmd_verify::{git, toplevel};
use crate::model::{Group, Landed, Status, Task, Worklist, WorklistStatus};
use crate::resolve::Index;
use crate::store::Store;
use crate::util;

// The `#[allow(dead_code)]` markers this module was built under are all gone:
// the attribute was the convention's marker for "its caller has not landed
// yet", taken off one item at a time with the `use` that reads it rather than
// as a blanket allow over the module that would go on hiding something
// genuinely dead. The last of them came off with `wsp worklist next` and `go`,
// which are what the whole module was written for.

/// Which question is being asked of a member, because the two cost different
/// amounts and are allowed to give different answers. See the module docs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reading {
    /// The store alone: a task at `review` or closed is finished with. Free,
    /// and what a surface redrawing four times a second can afford.
    Settled,
    /// Git as well: the member's branch is on the trunk. One process per
    /// member, and the only reading a barrier may open on.
    Landed,
}

/// What the store says about a member. The free half, and always computed —
/// it is what settles the ambiguous cases in the expensive half.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Settlement {
    /// Still somebody's to finish, and the word the store holds for it. A
    /// `blocked` or `parked` member reads here rather than being special-cased
    /// into finished: it does hold the barrier, and being named on the line
    /// that says what is holding it is how somebody comes to remove it.
    Open(Status),
    /// At `review` — the status everything in a worklist actually reaches,
    /// since `done` is Ed's.
    Review,
    /// `done`. Somebody decided the work was over.
    Closed,
    /// The store has never heard of the id: archived, or deleted. See
    /// [`dangling`].
    Gone,
}

impl Settlement {
    /// What the store says about a task already in hand.
    ///
    /// [`member`] asks the same question by id, and this is the half of it that
    /// is pure. A caller holding the whole task list — the watch's level read
    /// sweeps it once a tick — must not go back to the store per member, and
    /// must not spell *settled* out a second time: `review` is where worklist
    /// work stops, and a second copy of that sentence is how the two come to
    /// disagree.
    pub fn of(t: &Task) -> Settlement {
        match t.status() {
            Status::Review => Settlement::Review,
            Status::Done => Settlement::Closed,
            other => Settlement::Open(other),
        }
    }

    pub fn settled(&self) -> bool {
        matches!(self, Settlement::Review | Settlement::Closed | Settlement::Gone)
    }

    /// The word for a column, which is the status where there is one and the
    /// fact of absence where there is not.
    pub fn word(&self) -> &str {
        match self {
            Settlement::Open(s) => s.as_str(),
            Settlement::Review => Status::Review.as_str(),
            Settlement::Closed => Status::Done.as_str(),
            Settlement::Gone => "gone",
        }
    }
}

/// What git says about a member's branch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Landing {
    /// The branch is there and holds nothing the trunk has not got. **Landed
    /// work and a branch `wsp checkout` cut at the trunk tip are the same
    /// object**, so this is a reading and not a verdict: [`Standing`] settles
    /// it against the store exactly as it does [`NoBranch`], and for the same
    /// reason. See the module docs.
    Nothing,
    /// Commits the trunk has not got, and the name of the trunk branch they
    /// are not on — read from the repository rather than assumed to be
    /// `master`, because that is a fact about the repository and not about wsp.
    Ahead { commits: usize, trunk: String },
    /// No branch of this name, under this id or any it used to have. Either
    /// nothing has run for it, or it landed and was swept; [`Standing`] settles
    /// which against the store.
    NoBranch,
    /// Nowhere to ask: the member has no project, its project has no root,
    /// that root is not a git repository, or the trunk is on a detached HEAD
    /// with no branch to compare against. Design-only work legitimately lives
    /// here, which is why this is not an error.
    NoRepo,
}

/// One member, read. Both answers where both were asked, so the disagreement
/// between them is a thing a caller can print rather than a thing it has to
/// go and reconstruct.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Standing {
    pub id: String,
    pub settlement: Settlement,
    /// `None` under [`Reading::Settled`], and for a member the store has never
    /// heard of — there is no branch to ask about and no project to ask it in.
    pub landing: Option<Landing>,
    /// At `review`, ahead of the trunk, and the newest ready line is the
    /// branch's tip: finished by its agent and owed a verifier, which lands it.
    /// **Not [`Standing::finished`]** — the work is not on the trunk, so the
    /// barrier still waits.
    pub ready: bool,
    /// The member's newest pass is running in a seat wsp has not ended: its
    /// verifier has been started and has not given a verdict (`wsp-1169`).
    /// Read from the verification record, not from [`Standing::ready`], which
    /// goes false while the verifier's hold rebases the tree: the tip is then
    /// no longer the commit the ready line names, and the row reads as one with
    /// no verifier although the verifier is the one moving it.
    pub verifying: bool,
}

impl Standing {
    /// Whether this member is finished, under the reading it was read with.
    ///
    /// **Only one answer decides on git alone**, and it is the negative one:
    /// commits the trunk has not got are a fact, and nothing in the store
    /// overrides them. Every other answer falls back on the store, which is
    /// the judgement the module docs argue for — a branch that is missing, or
    /// is there holding nothing, is landed work when the task is settled and
    /// work that never began when it is not.
    pub fn finished(&self) -> bool {
        match &self.landing {
            None => self.settlement.settled(),
            Some(Landing::Ahead { .. }) => false,
            Some(Landing::Nothing | Landing::NoBranch | Landing::NoRepo) => {
                self.settlement.settled()
            }
        }
    }

    /// Finished, or ready and owed a verifier: the members a pass may open on.
    pub fn owes_a_verifier(&self) -> bool {
        self.finished() || self.ready
    }

    /// Reviewed, not on the trunk, and nothing is going to start or land it:
    /// no verifier is owed and none is running. The member the "no verifier
    /// yet" sentence is true of, and the only one it may be said to.
    pub fn without_a_verifier(&self) -> bool {
        self.settlement.settled() && !self.owes_a_verifier() && !self.verifying
    }

    /// Why it is not finished, in the words a reader can act on, and empty
    /// where it is finished or where the status word already says it.
    ///
    /// Nothing about the agent: who is standing on it is the claim's to say,
    /// and this module never asks backend.
    pub fn note(&self) -> String {
        match &self.landing {
            Some(Landing::Ahead { commits, trunk }) => {
                let n = if *commits == 1 { "1 commit".to_string() } else { format!("{commits} commits") };
                format!("{n} not on {trunk}")
            }
            // Both halves of the ambiguity, in that order, because the reader
            // at a barrier is nearly always looking at the first one: a tree
            // handed out minutes ago with nothing committed in it yet. The
            // second half is why the sentence does not simply say "not
            // started" — it may be work that is on the trunk and never reached
            // `review`, and telling somebody to go and spawn that is the
            // failure this predicate exists to prevent.
            Some(Landing::Nothing) if !self.settlement.settled() => {
                "nothing committed on its branch — or landed and never marked".into()
            }
            // Both halves here too, and for the reason `Nothing` gives above:
            // a branch is deleted with `-d`, which succeeds *because* the work
            // is merged, so a member closed by `wsp despawn` after it landed
            // arrives here with its task still open. Saying only "nothing has
            // run for it" sends a reader to spawn work that is on the trunk,
            // which is the very failure the sentence next door was written to
            // avoid, and it disagreed with `NoBranch`'s own doc.
            Some(Landing::NoBranch) if !self.settlement.settled() => {
                "no branch — nothing has run for it, or it landed and was swept".into()
            }
            Some(Landing::NoRepo) if !self.settlement.settled() => "no repository to look in".into(),
            _ => String::new(),
        }
    }
}

/// A member of a group behind the position, and which group that was.
///
/// The ordinal is a *position* and not an id — it is rewritten whenever a group
/// is inserted above it, which is why a log line names members rather than
/// numbers — so it is carried on an answer computed now and never written down.
/// It is here for one reason: see [`sweep`] and what it costs `--keep`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Behind {
    pub group: usize,
    pub member: Standing,
}

/// Where a worklist is up to.
///
/// The ordinal is 1-based because it is the number written in the file and
/// typed at the command line, and it is a *position* rather than an id: it is
/// rewritten on every write, which is why a log line names the members and not
/// the number.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Position {
    /// The first group whose barrier has not been passed, or `None` when every
    /// one of them has.
    ///
    /// **Not the first group whose members are finished.** Those are two
    /// different events and the distance between them is where a reading goes;
    /// see [`position`], and [`at_barrier`](Position::at_barrier) for the state
    /// that used to be drawn as a group already behind the run.
    pub at: Option<usize>,
    /// How many groups there are.
    pub of: usize,
    /// The members of the group at `at`, read — empty when there is no such
    /// group. Carried back rather than left to be asked for again, because
    /// under [`Reading::Landed`] asking again is another process per member,
    /// and because "waiting on 2" and the two lines under it are one answer.
    pub members: Vec<Standing>,
    /// Every member of every group *behind* the position, read.
    ///
    /// Carried back for a reason rather than for tidiness: the sweep a passed
    /// group licenses stands on exactly the fact that opened the barrier —
    /// the branch is on the trunk **and** somebody wrote a verdict on the group
    /// — so one walk has to answer both, or the destructive half is standing
    /// on a second computation that can disagree with the first.
    ///
    /// **The second half of that sentence used to be "and its members read as
    /// finished", which is not a barrier being passed and is not anybody's
    /// decision.** Driven on 2026-08-20: a two-group run whose first group had
    /// landed and whose barrier nobody had read, and `wsp checkout --sweep`
    /// took both of its trees and both of its branches with no `go` ever run —
    /// the licence for it manufactured by the walk itself. Nothing committed
    /// was lost, because every refusal below it held, and the trees a person
    /// was standing at that barrier to read were gone anyway. Groups below the
    /// floor are the whole of this list now.
    ///
    /// Every passed group and not only the one immediately behind, because the
    /// licence is word for word the same for all of them: a run where `--keep`
    /// was used once, or one that began before any of this existed, would
    /// otherwise leave trees that nothing ever comes back for. It costs nothing
    /// — these members were read on the way past.
    ///
    /// Each one says which group it was in, and that ordinal exists for exactly
    /// one reason: it is what lets [`sweep`] tell a caller that it is about to
    /// take trees an earlier `--keep` spared. See that function.
    pub passed: Vec<Behind>,
    /// Members of a group the run has already passed that do not read as
    /// finished. Empty in every ordinary run.
    ///
    /// This is the [`crate::model::Group::verdict`] floor's receipt, and it is
    /// carried out rather than swallowed. **Passing a barrier sweeps the trees
    /// behind it, and sweeping a tree deletes its branch** — `git branch -d`,
    /// which refuses unless the work is merged — so the evidence that opened
    /// the barrier is gone by design, and [`Standing::finished`] falls back on
    /// the store for a member with no branch: settled means it landed and was
    /// swept, unsettled means nothing ever ran for it.
    ///
    /// That fallback is right and it has one hole. A member whose branch landed
    /// but whose task never reached `review` — an agent that landed and then
    /// died, a status somebody forgot — reads as unfinished, and goes on
    /// reading that way after the sweep has taken the branch that was the only
    /// argument against it. Without the floor the position slips back onto a
    /// group already passed, and `wsp worklist next` offers to start members
    /// whose work is on the trunk: a second agent spawned onto landed work,
    /// which is the exact failure the barrier exists to prevent, caused by the
    /// barrier's own cleanup.
    ///
    /// It used to be worse and it is worth recording which half was fixed
    /// where. That member read *finished* while its branch stood and flipped to
    /// never-started when the sweep deleted it, so the barrier opened on the
    /// strength of a reading the sweep then destroyed. Settling `Nothing`
    /// against the store made the two sides of the sweep agree — the barrier no
    /// longer opens there at all — which leaves this floor holding one case
    /// rather than two: a group whose verdict is already written.
    ///
    /// So the walk does not stop below the floor — and it says who made it
    /// stop trying to. A member here is the disagreement this module exists to
    /// surface rather than resolve, and a caller that prints nothing about it
    /// is the floor quietly covering the thing it was put in to survive.
    pub slipped: Vec<Standing>,
    /// The ordinals of groups the run walked past carrying **no verdict** —
    /// barriers crossed in silence. Empty in every ordinary run.
    ///
    /// This is [`Position::slipped`] one level up: slipped names members below
    /// the floor that do not read as finished; this names groups below the
    /// floor that nobody wrote anything at. `at` cannot see either of them —
    /// the floor is the group after the *last* verdict, so a hole below it is
    /// stepped straight over — and monotonicity is right that it should not:
    /// pointing `at` back would reopen a barrier on a finished run and offer
    /// to spawn members whose work landed yesterday. What was missing was the
    /// report, and this is it, filled on the walk this answer already is and
    /// printed by every caller that prints `slipped`.
    ///
    /// The founding case is real: `phase-two` group 2 — three members, one of
    /// them from another project, 63.6M tokens between them — has no stop
    /// condition, no verdict and no log line recording its barrier being
    /// passed. Of the 26 groups across the six worklists whose runs are over,
    /// 25 carry a verdict; counted on the store, 2026-08-21.
    ///
    /// Four places read whether a verdict is empty, each meaning something
    /// different, and they are enumerated because a fifth spelling of the
    /// question is how two surfaces come to disagree about the same group:
    /// the floor in [`position`], for which silence is the wall the walk
    /// stands on; `go`'s already-finished stamp, which fills only what a
    /// start inherited; `verdict_lines`, which renders nothing where nothing
    /// is stored; and this list, which names the silence. This field replaced
    /// `passed_unwritten`, which recomputed the walk's own answer from `at`
    /// and let `ls` and `show` disagree about `phase-two` until it went.
    ///
    /// A draft has crossed no barriers whatever its members read as, so the
    /// draft arm of [`position`] never fills this: a plan composed out of work
    /// already at `review` would otherwise report every group in front of the
    /// first unfinished one as crossed in silence.
    pub unwritten: Vec<usize>,
    /// Which of the two questions was asked.
    ///
    /// Carried so that [`sweep`] can refuse the free answer. `Settled` is a
    /// task's status, which arrives before the commit is on the trunk — that is
    /// the `batch`'s costliest failure, and it must not be what a directory is
    /// removed on.
    pub reading: Reading,
}

impl Position {
    /// Every barrier passed. Not the same as the worklist being `done`, which
    /// is somebody saying there is nothing left to want from it — and not the
    /// same as every group's *work* being over, which is [`at_barrier`] on the
    /// last group there is.
    ///
    /// That last distinction is the one that cost something. This used to
    /// answer true the moment the final group's members finished, so a list
    /// whose last barrier nobody had ever read reported itself complete — and
    /// a list that says *every one of 4 finished* is a list nobody goes back
    /// to, which makes the final group's verdict the one most likely to be
    /// skipped and the one a person is most likely to read later as the
    /// summary of the whole run.
    ///
    /// [`at_barrier`]: Position::at_barrier
    pub fn finished(&self) -> bool {
        self.at.is_none()
    }

    /// The members holding the current group, in the order the group names
    /// them. What a barrier reports when it will not open.
    pub fn holding(&self) -> Vec<&Standing> {
        self.members.iter().filter(|s| !s.finished()).collect()
    }

    /// The group at the position has nothing left holding it, so what the run
    /// is waiting for is the barrier and not the work.
    ///
    /// **The third state, and the one no surface could draw.** `at` says which
    /// group, `holding` says what is still outstanding in it, and between them
    /// there was no way to tell a group whose work was done and whose verdict
    /// nobody had written from a group that had been passed — so every surface
    /// drew it as passed. It is not a fourth thing to compute: the members are
    /// already read and carried, and this reads them.
    ///
    /// **It answers under the reading it was asked with**, which matters here
    /// more than anywhere else in the module. Under [`Reading::Settled`] it
    /// says the store has nothing outstanding, which arrives before the commit
    /// is on the trunk; only [`Reading::Landed`] may be spoken of as a barrier
    /// about to open, and a caller on the free reading owes its sentence that
    /// caveat.
    ///
    /// A group with no members at all is at its barrier from the moment the
    /// run reaches it, which is the honest answer: there is nothing in it to
    /// wait for and somebody still has to say so.
    pub fn at_barrier(&self) -> bool {
        self.at.is_some() && self.holding().is_empty()
    }
}

/// Where the run is up to: the first group whose barrier has not been passed,
/// under `reading`.
///
/// # A barrier is crossed by `go`, and the members finishing is not that event
///
/// This walked past a group the moment its members read as finished, and that
/// is `worklist-049`. Two different facts were being used as one: *the work
/// landed*, which git and the store answer, and *a barrier was crossed*, which
/// only a person does and which the [`crate::model::Group::verdict`] is the
/// record of. The whole design exists to put a reading between them — so a
/// group whose work is done and whose verdict nobody has written is not behind
/// the run. It is where the run is standing, and [`Position::at_barrier`] is
/// what says so.
///
/// Driven on 2026-08-20 against a two-group list. `wsp worklist show` reported
/// `at group 2 of 2` and drew `✓` on the group `wsp worklist next` was at that
/// same minute asking for a sentence about. With the second group landed as
/// well it said *every one of 2 finished*, and the `go` that followed wrote a
/// verdict on the last group only: the first barrier's stop condition was
/// never put to anybody and that group carries no verdict to this day. The
/// barrier was not merely mis-drawn, it was skipped.
///
/// # So the position is the floor, and that is the whole of it
///
/// `floor` is the group after the last one carrying a verdict. Because it is
/// the *last* such group, nothing above it has one, and "the first group not
/// finished, of those still in front of somebody" and "the first group whose
/// barrier is shut" stop being two questions. Collapsing them is the fix.
///
/// It is still derived and still never written. What it is derived from is the
/// record of which barriers a person crossed rather than a status somebody has
/// to remember to set, which is the same argument `status` makes one field up.
/// Where the *work* has got to is the members carried back on the answer, read
/// every time and written down nowhere — the `batch` handbook's failure is
/// closed where it was always closed.
///
/// # What it costs
///
/// Groups ahead of the position are not asked about at all, so the expensive
/// reading is one git process per member of the group being waited on and of
/// the ones behind it. That is what it always was and it is now strictly less:
/// the walk stops at the floor instead of running on through every group whose
/// members happened to be finished.
///
/// A worklist with no groups is finished, which is the honest answer: there is
/// nothing left in it to start.
///
/// # Below the floor
///
/// [`Position::slipped`] is unchanged and is still needed. A group *below* the
/// floor whose members do not read as finished is a barrier somebody crossed
/// over work that is not there — the run does not go back for it, and it is
/// carried out to be printed rather than swallowed.
///
/// # The one list where the two questions do not diverge
///
/// **A list nobody has started has no barrier behind any of its groups.** The
/// only barrier a draft has is the one in front of group 1, which is the list's
/// own `## Overview` — see `Gate::Start`. So there is nothing there for the
/// walk to stop at, and the honest answer for a plan is the one somebody
/// reading it wants: the first group not finished, which is where the run will
/// begin. `wsp worklist go` stamps everything before that as having been
/// finished before the list existed, and from the moment it does, this is the
/// barrier walk for the rest of the run.
/// How many groups a started run has crossed: the group after the last one
/// carrying a verdict, 0-based — so the run stands at ordinal `floor + 1`, and
/// is finished when that is past the last group. See [`position`] for why the
/// last verdict and not the first unfinished group. A function of its own
/// because [`Running`] asks it too, and has to get the answer `position` gets
/// without the git half `position` may be asked to pay for.
fn floor(groups: &[Group]) -> usize {
    crate::model::crossed(groups)
}

/// What `go` writes after the date in the verdict of a group that was finished
/// before the list started: nobody passes it, so no `worklist-go` names it.
pub const FINISHED_AT_START: &str = "already finished when the list started";

/// How many barriers the run has passed — [`floor`], for the ask that was
/// raised at one: it is over when its ordinal is at or below this.
pub fn crossed(groups: &[Group]) -> usize {
    crate::model::crossed(groups)
}

pub fn position(store: &Store, w: &Worklist, reading: Reading) -> Position {
    let groups = w.groups();
    let draft = w.status() == crate::model::WorklistStatus::Draft;
    let floor = floor(&groups);
    let mut repos = Repos::new(store);
    let mut passed: Vec<Behind> = Vec::new();
    let mut slipped: Vec<Standing> = Vec::new();
    let mut unwritten: Vec<usize> = Vec::new();
    for (i, g) in groups.iter().enumerate() {
        let members = group(store, &mut repos, g, reading);
        // The first group nobody has written a verdict on — or, on a plan with
        // no barriers in it yet, the first one that is not finished. Whether
        // the group being stopped at is finished is a different answer, and it
        // is on the record this returns rather than in this condition.
        let stop = match draft {
            true => !members.iter().all(Standing::finished),
            false => i + 1 > floor,
        };
        if stop {
            return Position {
                at: Some(i + 1),
                of: groups.len(),
                members,
                passed,
                slipped,
                unwritten,
                reading,
            };
        }
        // Below the floor and not finished: walked past, and named. A group
        // whose barrier was passed goes on the `passed` list whatever its
        // members now say — `cmd_checkout::sweep_passed` judges every tree
        // again before it removes it, so a member that is genuinely not landed
        // is kept there and named rather than taken on this list's word.
        slipped.extend(members.iter().filter(|s| !s.finished()).cloned());
        passed.extend(members.into_iter().map(|member| Behind { group: i + 1, member }));
        // Below the floor and carrying nothing: walked past in silence, and
        // named. The stop above is what makes this sound — it fires before
        // this line, so only groups behind the last verdict are ever collected
        // here, and the group standing at the barrier reads as exactly that
        // rather than as an answer to a question nobody has reached yet.
        if !draft && g.verdict.trim().is_empty() {
            unwritten.push(i + 1);
        }
    }
    Position { at: None, of: groups.len(), members: Vec::new(), passed, slipped, unwritten, reading }
}

/// Every member of one group, in the order the group names them.
pub fn group(store: &Store, repos: &mut Repos, g: &Group, reading: Reading) -> Vec<Standing> {
    g.members.iter().map(|m| member(store, repos, m, reading)).collect()
}

/// How one member stands.
///
/// The read is [`Store::task_now`] and not [`Store::task`], and this is the
/// site that argues for it hardest: `Settlement::Gone` is *settled*, so a
/// member the store could not find stopped holding its group, the run walked
/// on past work still sitting on its branch, and `go` wrote "no task answers
/// to <old id>" into the log where it reads later as evidence somebody
/// archived it. Reproduced 2026-08-19 on `worklist-015`.
///
/// `Standing::id` is the id the task answers to **now**, which is not always
/// the id the worklist names it by. It is the current one because that is the
/// identity everything downstream is keyed on: a tree is named after the id it
/// was cut under, and [`passed_by_running`] expands the current id *backwards*
/// through `ids.json` to reach the older names a directory walk sees. Handing
/// it the older name gives it nothing to expand and loses the newer one.
pub fn member(store: &Store, repos: &mut Repos, id: &str, reading: Reading) -> Standing {
    let task = store.task_now(&repos.renamed, id);
    let settlement = match &task {
        None => Settlement::Gone,
        Some(t) => Settlement::of(t),
    };
    let (landing, tip) = match (reading, &task) {
        (Reading::Settled, _) => (None, None),
        (Reading::Landed, None) => (None, None),
        (Reading::Landed, Some(t)) => {
            let (l, tip) = landing_and_tip(repos, t);
            (Some(l), tip)
        }
    };
    let ready = match (&settlement, &landing, &task, &tip) {
        (Settlement::Review, Some(Landing::Ahead { .. }), Some(t), Some(tip)) => {
            crate::repair::ready(t).is_some_and(|r| crate::verification::same_commit(&r, tip))
        }
        _ => false,
    };
    let verifying = task.as_ref().is_some_and(|t| {
        crate::verification::passes(t).last().is_some_and(|p| p.state == crate::verification::State::Running && p.standing())
    });
    let id = task.map_or_else(|| id.to_string(), |t| t.id);
    Standing { id, settlement, landing, ready, verifying }
}

/// The members no task answers to, across the whole list rather than only the
/// group being waited on.
///
/// Separate from [`position`] because the two are wanted at different moments:
/// a dangling id in group 4 is worth knowing at the barrier after group 1,
/// while there is still time to put something back. The caller prints it and
/// writes it to the worklist's log — this only finds it, because removing it is
/// the one thing nothing here is allowed to do.
pub fn dangling(store: &Store, w: &Worklist) -> Vec<String> {
    let mut out = Vec::new();
    // Read once for the whole list rather than per member, as
    // `passed_by_running` reads it: a list is a handful of groups of a handful
    // of ids, and this is asked on a surface that redraws.
    let renamed = store.renamed_ids();
    for g in w.groups() {
        for m in g.members {
            if store.task_now(&renamed, &m).is_none() && !out.contains(&m) {
                out.push(m);
            }
        }
    }
    out
}

// ---- the list of lists --------------------------------------------------
//
// Everything above answers "where is this run up to". This answers the
// question one storey up, which nothing did: **of all the worklists there
// have ever been, which ones want somebody.**
//
// It lives here rather than in `cmd_worklist` because it is the same kind of
// thing as `position` — a reading over the store, derived and never written —
// and because it has two callers that must not disagree: `wsp worklist ls`
// and the panel's `worklists` section, which draws the same segments at both
// sidebar widths (`worklist-ui-007`). A predicate spelled twice is two
// predicates by the end of the month.

/// Whose a worklist is now.
///
/// # Not `status`, and this is the trap the design was written around
///
/// `wsp worklist done` means *nothing left to want from the run*. It does not
/// mean anybody judged what came out of it, and the two are not close. Counted
/// on the live store on 2026-08-20: **five worklists were `done` and every one
/// of their 47 members was sitting at `review`** — not one had been `done`-ed.
/// A list segmented on `status == done` would therefore have hidden 100% of
/// the work the surface exists to surface, and drawn an empty list.
///
/// That is `worklist-052`'s error one storey up: *the run is over* read as
/// *there is nothing left*.
///
/// The store moved under that count while this was being built, which is the
/// better evidence: by 2026-08-21 Ed had `done`-ed four of those five, and the
/// axis moved with him — four `Closed`, and `phase-two` still `Unjudged` on a
/// barrier nobody ever wrote at. A status filter would have drawn the same
/// empty list on both days.
///
/// # So the axis is whose it is, and it needs no new state
///
/// `done` on a task is Ed's, on every task, and that is already decided. So
/// the three segments fall out of what is already written down, and every part
/// of the predicate reads the store alone: [`Settlement`], [`dangling`], and
/// the verdict on a [`crate::model::Group`].
///
/// Ordering is by last activity, newest first — never by slug, which is what
/// `ls` sorted on and which put `phase-five` above `phase-four` above
/// `phase-one` above `phase-six`. See [`Listed::activity`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Segment {
    /// `draft`, `running` or `held`: the run is in motion, or stopped with its
    /// reason in the log. Whether its rows have been judged is not the
    /// question yet.
    Running,
    /// `parked`: a person paused it, and nothing is going to move it until
    /// somebody resumes it. A segment of its own because `wsp-173`'s whole
    /// complaint is a paused list that read `running` — drawn under that
    /// heading it would go on reading as a run something is advancing.
    Parked,
    /// The run is over and something on it is still somebody's: a member at
    /// `review`, a barrier nobody wrote a verdict at, or a member that has
    /// gone. Every finished worklist in the store is here.
    Unjudged,
    /// Every member `done`, every barrier answered, nothing dangling. Nothing
    /// left for anybody, and the only segment that may be hidden behind a
    /// count.
    ///
    /// The design expected this to be empty for a while yet. It was not: on
    /// 2026-08-21, four of the eight worklists in the store were here, because
    /// Ed had worked through phases one, three, four and five in the interval.
    /// The collapse is what stops the list going wrong in a month — at roughly
    /// one new worklist a night and no verb anywhere that removes one — and it
    /// is already carrying four rows.
    Closed,
}

impl Segment {
    /// The word a surface prints, and the same word in both of them.
    pub fn word(&self) -> &'static str {
        match self {
            Segment::Running => "running",
            Segment::Parked => "parked",
            Segment::Unjudged => "unjudged",
            Segment::Closed => "closed",
        }
    }
}

/// The six words a worklist's `status` is read as (`wsp-382`).
///
/// **Read, not stored, for four of them.** The record keeps the word it was
/// written with — `draft`, `running`, `held`, `parked`, `done`, and now
/// `planned` and `cancelled` — and a list from before this migrates on read:
/// draft→init, running→executing, `done` with something still standing (the
/// segment [`Segment::Unjudged`])→complete, `done` with nothing standing
/// →closed. Reading rather than rewriting is what leaves every list's log, and
/// its file, as it was.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListStatus {
    Init,
    Planned,
    Executing,
    Complete,
    Closed,
    Cancelled,
}

impl ListStatus {
    pub fn word(&self) -> &'static str {
        match self {
            ListStatus::Init => "init",
            ListStatus::Planned => "planned",
            ListStatus::Executing => "executing",
            ListStatus::Complete => "complete",
            ListStatus::Closed => "closed",
            ListStatus::Cancelled => "cancelled",
        }
    }
}

/// What an `executing` list is stood still for. Three flags and not three
/// statuses: the run is still the run, and each clears on its own.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Flags {
    /// A barrier said hold.
    pub held: bool,
    /// A manual group is the one the run is at, or a question only the person
    /// can close is open on the list.
    pub waiting_on_ed: bool,
    /// A person paused it; only `resume` moves it.
    pub parked: bool,
    /// Every unfinished member is a row a collecting measure holds
    /// (`wsp-778`): the list stands on data, not on a seat.
    pub collecting: bool,
}

impl Flags {
    /// The words, for a table cell: `held`, `waiting on Ed`, `parked`.
    pub fn words(&self) -> Vec<&'static str> {
        let mut out = Vec::new();
        if self.held {
            out.push("held");
        }
        if self.waiting_on_ed {
            out.push("waiting on Ed");
        }
        if self.parked {
            out.push("parked");
        }
        if self.collecting {
            out.push("collecting");
        }
        out
    }

    pub fn json(&self) -> serde_json::Value {
        serde_json::json!({ "held": self.held, "waiting_on_ed": self.waiting_on_ed, "parked": self.parked })
    }
}

/// A list's status and, if it is executing, the flags on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Phase {
    pub status: ListStatus,
    pub flags: Flags,
}

impl Phase {
    /// The cell `ls` and `show` print: `executing`, or `executing (held)`.
    pub fn text(&self) -> String {
        match self.flags.words() {
            w if w.is_empty() => self.status.word().to_string(),
            w => format!("{} ({})", self.status.word(), w.join(", ")),
        }
    }
}

/// Is the person owed something on this list: the group the run is at is
/// `manual`, or a question only the person may close is open about the list,
/// one of its groups, or one of its members. What wsp only reports to them
/// ([`crate::lapse::is_standing_notice`]) is owed nothing by the run.
fn waiting_on_ed(store: &Store, w: &Worklist, at: Option<usize>) -> bool {
    let groups = w.groups();
    if at.and_then(|n| groups.get(n.wrapping_sub(1))).is_some_and(|g| g.agent == crate::model::MANUAL) {
        return true;
    }
    use crate::message::About;
    crate::message::for_the_person(store).iter().filter(|m| !crate::lapse::is_standing_notice(m)).any(|m| match &m.about {
        About::Scope(s) | About::Group { scope: s, .. } => *s == w.id,
        About::Task(t) => groups.iter().any(|g| g.members.iter().any(|m| m == t)),
        About::Nothing => false,
    })
}

/// The status and flags of a list whose [`Segment`] is already known.
pub fn phase_of(store: &Store, w: &Worklist, segment: Segment, at: Option<usize>) -> Phase {
    let status = match segment {
        Segment::Running if w.status() == WorklistStatus::Draft && w.is_planned() => ListStatus::Planned,
        Segment::Running if w.status() == WorklistStatus::Draft => ListStatus::Init,
        Segment::Running | Segment::Parked => ListStatus::Executing,
        Segment::Unjudged => ListStatus::Complete,
        Segment::Closed if w.is_cancelled() => ListStatus::Cancelled,
        Segment::Closed => ListStatus::Closed,
    };
    let mut flags = Flags::default();
    if status == ListStatus::Executing {
        flags.held = w.status() == WorklistStatus::Held;
        flags.parked = w.status() == WorklistStatus::Parked;
        flags.waiting_on_ed = waiting_on_ed(store, w, at);
        flags.collecting = !flags.held && !flags.parked && crate::measuring::standing_on(store, w);
    }
    Phase { status, flags }
}

/// [`phase_of`] off a reading the caller already has, for the surfaces that
/// hold a [`Position`] and not a [`Listed`].
pub fn phase(store: &Store, w: &Worklist, at: &Position) -> Phase {
    let segment = match w.status() {
        WorklistStatus::Draft | WorklistStatus::Running | WorklistStatus::Held => Segment::Running,
        WorklistStatus::Parked => Segment::Parked,
        WorklistStatus::Done if w.is_cancelled() => Segment::Closed,
        WorklistStatus::Done => {
            let gone = dangling(store, w);
            let renamed = store.renamed_ids();
            let open = w
                .groups()
                .iter()
                .flat_map(|g| g.members.iter())
                .filter_map(|m| store.task_now(&renamed, m))
                .filter(|t| !matches!(Settlement::of(t), Settlement::Closed))
                .count();
            if open == 0 && gone.is_empty() && at.unwritten.is_empty() { Segment::Closed } else { Segment::Unjudged }
        }
    };
    phase_of(store, w, segment, at.at)
}

impl Listed {
    /// This list's status and flags — what `ls` prints in its status column.
    pub fn phase(&self, store: &Store) -> Phase {
        phase_of(store, &self.list, self.segment, self.at.at)
    }
}

/// One worklist, read for a list of them.
///
/// **Nothing here starts a process.** Every field is the store — a small file
/// per member and the record's own text — which is what lets the panel redraw
/// it four times a second and keeps `wsp worklist ls` the cheap verb an agent
/// runs at every barrier. The membership is walked twice over: once by
/// [`position`], which stops where the run is, and once here, which is what
/// the count of rows still standing needs and what [`position`] must not be
/// made to pay for.
#[derive(Debug, Clone)]
pub struct Listed {
    pub list: Worklist,
    pub segment: Segment,
    /// Where the run is up to, under [`Reading::Settled`]. **The one
    /// computation**, and the reason this struct carries it rather than
    /// leaving each surface to ask: `worklist-049` drew a tick on a barrier
    /// nobody had read, three times, once into a permanent record, and every
    /// one of those was a surface that had worked the position out for itself.
    pub at: Position,
    /// Members the store does not say `done` about — the rows standing between
    /// this list and [`Segment::Closed`], and the number both surfaces draw on
    /// the right.
    ///
    /// A member that has gone is not counted here and is on [`Listed::gone`]
    /// instead: the count is of rows somebody can act on, and there is no row
    /// left to act on. It still keeps the list out of `Closed`.
    pub open: usize,
    /// [`dangling`]'s answer: members no task answers to. **A worklist with
    /// one is never `Closed`** — the `gone` line exists to be the last chance
    /// to put something back, and hiding the list behind a count is how that
    /// chance is lost.
    pub gone: Vec<String>,
    /// When anything last happened on this run, in epoch seconds — the sort
    /// key, and the only ordering the list has ever had that carries
    /// information.
    ///
    /// **Two clocks, because neither alone is activity.** The worklist's own
    /// `## Log` holds what happened to the *run* — composed, started, each
    /// barrier passed, done — and nothing else writes there; the members hold
    /// what happened to the *work*, and a group grinding away between two
    /// barriers moves those and touches the log not at all. The half that
    /// matters most for a finished list is the second one: Ed judging rows out
    /// of a run that ended last week is activity on it, and it is invisible in
    /// the log.
    ///
    /// Falls back to `created` — and only falls back to it, because creation
    /// is the first thing that happened to a list rather than a third clock to
    /// take the maximum of.
    pub activity: i64,
}

/// Where the run is up to, in one mark — the answer `wsp worklist ls` draws in
/// its AT column and the panel's worklists section draws on its line.
///
/// Four answers, and the fourth is the one this mark did not have. A finished
/// list reading `5` beside `5` groups would say it is on the last one, which is
/// the one thing it is not — so a run with no position left to have draws a
/// mark. **But a tick on a run that walked past a barrier nobody wrote at is a
/// tick this surface has not got**: `phase-two` drew one, and the design read
/// it off `ls` as one of the five and said so.
///
/// It lives here rather than in either caller for the reason [`listing`] does:
/// two surfaces draw it, and a second spelling of the question is how they come
/// to disagree about the same run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AtMark {
    /// A run still in motion: which group it stands at. A dangling member on
    /// one is not flagged here — where the run is up to is what a running row
    /// is read for, and `next` and `go` both name a dangling member at the
    /// barrier loudly enough.
    Group(usize),
    /// No groups yet.
    Empty,
    /// Nothing left to stand at, and something wrong with that: a barrier
    /// somebody crossed without writing at it, or a member that has gone.
    /// Which one, and which group or member, is `show`'s job — this says only
    /// that there is something to go and look at.
    Flagged,
    /// Every barrier answered and nothing gone. The tick, earned.
    Passed,
}

impl AtMark {
    /// The mark itself, for callers that paint their own colours. A group
    /// number is drawn as its digits and nothing else: `ls` has always printed
    /// `12`, and a panel that drew one glyph for it would be a second answer.
    pub fn text(self) -> String {
        match self {
            AtMark::Group(n) => n.to_string(),
            AtMark::Empty => "·".into(),
            AtMark::Flagged => "!".into(),
            AtMark::Passed => "✓".into(),
        }
    }
}

/// That mark, off a reading.
pub fn at_mark(l: &Listed) -> AtMark {
    match (l.at.at, l.at.of) {
        (Some(n), _) => AtMark::Group(n),
        (None, 0) => AtMark::Empty,
        (None, _) if !l.at.unwritten.is_empty() || !l.gone.is_empty() => AtMark::Flagged,
        (None, _) => AtMark::Passed,
    }
}

/// Which groups carry something a person has to see: a member of a group the
/// run already passed that does not read as finished, or a barrier crossed
/// with nothing written at it.
///
/// Both halves come off one [`Position`] read — the ordinals are carried on
/// `passed` and on `unwritten`, filled by the same walk — so the mark needs no
/// second reading of anything.
pub fn flagged_groups(pos: &Position) -> BTreeSet<usize> {
    let mut out: BTreeSet<usize> =
        pos.passed.iter().filter(|b| !b.member.finished()).map(|b| b.group).collect();
    out.extend(pos.unwritten.iter().copied());
    out
}

/// Every worklist, segmented and ordered: the answer both surfaces draw.
///
/// Sorted by segment and then by last activity, newest first, with the slug as
/// the tie-break so that two lists touched in the same second do not swap
/// places between two redraws.
pub fn listing(store: &Store, lists: Vec<Worklist>) -> Vec<Listed> {
    let mut out: Vec<Listed> = lists.into_iter().map(|w| listed(store, w)).collect();
    out.sort_by(|a, b| {
        a.segment
            .cmp(&b.segment)
            .then(b.activity.cmp(&a.activity))
            .then(a.list.id.cmp(&b.list.id))
    });
    out
}

/// One worklist read: the whole membership, not only the group being waited
/// on.
///
/// [`position`] deliberately does not read the groups ahead of where the run
/// is — that is what makes the expensive reading affordable — so the count of
/// rows still standing has to walk the membership itself. Under
/// [`Reading::Settled`] that is one small file read per member, which is what
/// `position` costs for the group it is at.
fn listed(store: &Store, w: Worklist) -> Listed {
    let at = position(store, &w, Reading::Settled);
    let gone = dangling(store, &w);

    let renamed = store.renamed_ids();
    let mut open = 0usize;
    let mut worked = 0i64;
    for g in w.groups() {
        for m in &g.members {
            // `task_now`, not `task`: a member the worklist names by an id it
            // was written down under is not at the path that id spells, and
            // reading it as absent would count a live row as gone. The same
            // read `member` makes, for the same reason.
            let Some(t) = store.task_now(&renamed, m) else { continue };
            worked = worked.max(util::epoch_of(&t.updated));
            if !matches!(Settlement::of(&t), Settlement::Closed) {
                open += 1;
            }
        }
    }

    let segment = match w.status() {
        WorklistStatus::Draft | WorklistStatus::Running | WorklistStatus::Held => Segment::Running,
        WorklistStatus::Parked => Segment::Parked,
        // Every member done, nothing dangling, and no barrier behind the walk
        // crossed in silence (`at.unwritten`). A list `done` short of its last
        // barrier was closed by a person, so a barrier still shut does not
        // keep it unjudged once its rows are done.
        // A cancelled list has nothing left to judge: its rows were put back.
        WorklistStatus::Done if w.is_cancelled() => Segment::Closed,
        WorklistStatus::Done if open == 0 && gone.is_empty() && at.unwritten.is_empty() => {
            Segment::Closed
        }
        WorklistStatus::Done => Segment::Unjudged,
    };

    // `created` is a fallback and not a third clock: it is the *first* thing
    // that happened to a list, so folding it in with `max` would be harmless
    // on any real record and is wrong on the one it is there for — a list
    // composed a minute ago out of rows that last moved a fortnight back would
    // read as activity that has not happened.
    let activity = match worked.max(logged_at(&w)) {
        0 => util::epoch_of(&w.created),
        last => last,
    };
    Listed { list: w, segment, at, open, gone, activity }
}

/// The last thing the run wrote about itself, in epoch seconds, or 0.
///
/// The shape is the store's own dated bullet — `- <stamp> …` — and both stamp
/// shapes count, because a line written before 2026-08-17 stored a bare date
/// and there is nothing to convert it from. The maximum rather than the last
/// line, so a log somebody has hand-edited out of order still answers with the
/// most recent thing in it.
fn logged_at(w: &Worklist) -> i64 {
    w.section("Log")
        .unwrap_or_default()
        .lines()
        .filter_map(|l| l.trim().strip_prefix("- ").and_then(|r| r.split_once(' ')))
        .filter(|(stamp, _)| util::is_stamp(stamp))
        .map(|(stamp, _)| util::epoch_of(stamp))
        .max()
        .unwrap_or(0)
}

/// Take away the trees of the members behind this barrier, and of the group
/// whose barrier is being crossed.
///
/// **The group being crossed is the one the position is standing at**, not the
/// one before it: `at` is the first group nobody has written a verdict on, so
/// the group whose trees this barrier releases is on [`Position::members`] and
/// not yet on [`Position::passed`]. `worklist-049` moved that line, and reading
/// the sweep off `passed` alone would now leave every crossed group's trees
/// standing where the last thing anybody wanted was more of them.
///
/// **This is the one destructive thing in the whole worklist design, and the
/// only part of this module that is not a question.** A sentence belongs in the
/// module header saying so; it is here rather than there because two agents
/// were in this file at once on 2026-08-19 and neither was to edit line 1.
///
/// The evidence is exactly the evidence that opened the barrier, which is why
/// [`Position`] carries the members it passed on its way through rather than
/// sending the sweep to ask again: two computations under one act is two
/// answers that can disagree, and the one holding the `rm -rf` is the wrong one
/// to be second.
///
/// **The one place in this design that destroys directories on a predicate
/// without being asked**, so read [`cmd_checkout::Why::Landed`] before touching
/// the predicate: it is `Why::Idle` — nothing uncommitted, nothing the trunk
/// has not got — plus one piece of evidence, and it is narrower than `Idle`
/// rather than broader. What the worklist adds is that a member of a group it
/// has declared finished is not the tree made thirty seconds ago for an agent
/// who has not typed yet: something put an agent on it, and its work is on the
/// trunk.
///
/// The evidence has to be the expensive reading and the argument is not
/// symmetrical. `Settled` says a task is at `review`, which arrives *before*
/// the commit is on the trunk — that is the `batch`'s costliest failure, and it
/// is not a thing to remove a directory on. So a `Settled` position is refused
/// here rather than quietly re-read, because re-reading it would put a second
/// computation under the destructive half that can disagree with the first.
///
/// # `--keep` defers, it does not opt out, and the caller must say so
///
/// The caller's `--keep` is simply not calling this. That reads as an opt-out
/// and it is not one, because this sweeps **every** group behind the position
/// rather than only the one just crossed. So a barrier passed with `--keep`
/// spares its trees, and the *next* `go` takes them, because by then that group
/// is one more group behind and the licence for it is word for word the same:
///
/// ```text
/// barrier 1, --keep   nothing swept
/// barrier 2, normal   group 1 and group 2 both go
/// ```
///
/// That is a real cost and it is chosen rather than overlooked. Sweeping only
/// the group just crossed would leave a `--keep`ed group's trees with nothing
/// that ever comes back for them — the 18-worktree finding, reintroduced by the
/// flag meant to be careful. Making `--keep` *sticky* would need a written mark
/// on a group saying "kept", which is a field that can go stale on a record
/// whose whole design is that its position is derived and never written, and it
/// would still leak the trees at the end.
///
/// What is not acceptable is doing it quietly: somebody who kept a tree in
/// order to go and look at it loses it one barrier later without being told,
/// which is the failure `--keep` exists to prevent, delayed by one group. So
/// [`Sweep::earlier`] names exactly those trees and **the caller is obliged to
/// print them** — "sweeping 6 trees, 2 of them from groups passed earlier" is
/// the whole of the fix, and it arrives where the decision is being made. The
/// argument for sweeping automatically is that a manual procedure gets
/// abandoned; the answer to that is not to make the automatic one quieter.
///
/// What `--keep` still buys is real, and it is worth being clear that no work is
/// at stake either way: a removed tree comes back with `wsp checkout <id>`,
/// because `remove` deletes the branch with `-d` and git refuses that unless
/// the work is merged, and uncommitted work stops the removal outright. `--keep`
/// buys the convenience of looking, for one barrier.
///
/// Why this is automatic at all, since it is the question somebody will ask:
/// it was manual for two nights and happened zero times in them, leaving 18
/// worktrees and 19 orphaned workspaces in one of them. A procedure run by hand
/// at the end of a long piece of work is a procedure abandoned halfway when
/// something more interesting happens, which is the finding `stale`'s own
/// header already records. The barrier is also the only moment in a run when
/// nothing is in flight, which is why cleanup belongs here and could not have
/// belonged anywhere under the lanes this replaces. The caller opts out with
/// `--keep`, and the two refusals that are not optional — uncommitted work, and
/// a member still holding its claim — are [`cmd_checkout::sweep_passed`]'s.
///
/// Members the store has never heard of, and members with no project to look
/// in, are passed over: there is no repository to find a tree in. They are
/// still named by [`dangling`], which is a different question and a different
/// moment.
pub fn sweep(store: &Store, p: &Position, dry: bool) -> Result<Sweep, String> {
    if p.reading != Reading::Landed {
        return Err("a tree is removed on the landed reading and never on the settled one".into());
    }
    let mut repos = Repos::new(store);
    let mut members = Vec::new();
    // Every group behind the position, **and the group at it**. `at` is the
    // first group nobody has written a verdict on, so the group whose barrier
    // this call is crossing is the one the position is standing at rather than
    // the one before it — and it is on `members`, not on `passed`. Taken only
    // when nothing is holding it: a group still being worked is not a group
    // whose barrier anybody is crossing, and this is the end of the design
    // that removes directories.
    let crossing = p.at_barrier().then(|| p.members.iter()).into_iter().flatten();
    for m in p.passed.iter().map(|b| &b.member).chain(crossing) {
        // `m.id` is already the id the task answers to now — `member` resolved
        // it — but the read goes through `Store::task_now` anyway so that
        // nothing here depends on that having been done upstream.
        let Some(project) = store.task_now(&repos.renamed, &m.id).and_then(|t| t.project) else {
            continue;
        };
        // One `Passed` per trunk the project could mean, not just the first —
        // `sweep_passed` already skips a trunk with no `.worktrees/<task>` on
        // disk, so naming every trunk costs nothing where there is one root
        // and finds the tree where there are two, instead of only ever
        // looking in the first.
        for trunk in repos.of(&project) {
            members.push(cmd_checkout::Passed {
                task: m.id.clone(),
                trunk: trunk.dir,
                trunk_branch: trunk.branch,
            });
        }
    }
    let closed = cmd_checkout::finished(store);
    let occupied = cmd_checkout::Occupied::now(store);
    let swept = cmd_checkout::sweep_passed(&members, &closed, &|t, d| occupied.of(t, d), dry);

    // The group this barrier is the far side of, which is the one the position
    // is standing at — and when there is no position left, the last group
    // there is. Its own members are on `p.members`, so the filter below never
    // finds them on `passed` and never calls them earlier work.
    let crossed = p.at.unwrap_or(p.of);
    let earlier = swept
        .removed
        .iter()
        .filter(|t| p.passed.iter().any(|b| &&b.member.id == t && b.group < crossed))
        .cloned()
        .collect();
    Ok(Sweep { swept, earlier })
}

/// What one barrier's sweep did, and the part of it the caller has to say out
/// loud.
pub struct Sweep {
    /// What was removed, what branch outlived its tree, and what was left
    /// standing and why — [`cmd_checkout::sweep_passed`]'s own answer.
    pub swept: cmd_checkout::Swept,
    /// The removed trees that belonged to a group passed *before* the barrier
    /// just crossed. Named separately because these are the ones an earlier
    /// `--keep` spared, and the caller owes the reader a sentence about them.
    pub earlier: Vec<String>,
}

/// The list that has `task` as a member and has not ended — running, held or
/// parked — first in slug order. A row in one is that list's to start: a held
/// or parked list starts nothing, its members' legs included (`wsp-356`), so a
/// row's own launch asks this and not [`Running::list_of`], which knows only
/// running lists. A draft is a plan and holds nobody.
pub fn open_list_of<'a>(lists: &'a [Worklist], task: &str) -> Option<&'a Worklist> {
    lists.iter().find(|w| {
        matches!(w.status(), WorklistStatus::Running | WorklistStatus::Held | WorklistStatus::Parked)
            && w.groups().iter().any(|g| g.members.iter().any(|m| m == task))
    })
}

/// Every task a *running* worklist has passed, and the ids those tasks used to
/// have.
///
/// The same licence [`sweep`] acts on, in the shape `wsp checkout --sweep` and
/// `wsp doctor` want it: they walk directories and ask about names, where the
/// barrier walks members.
///
/// **Passed means a verdict was written on the group**, and this is the caller
/// where that matters most, because it is the one that hands a licence to a
/// command run by somebody who is not at the barrier at all. It used to mean
/// *the members read as finished*, and a `wsp checkout --sweep` typed in the
/// repository then took the trees and the branches of a group whose stop
/// condition nobody had answered, with no `go` ever run. Reproduced
/// 2026-08-20; see [`Position::passed`].
///
/// It deliberately does **not** include the group at the position, however
/// finished its work reads. That group's trees go when its barrier is crossed
/// and [`sweep`] takes them, which is the moment somebody is looking.
///
/// Former ids are in it because a tree made before its task was renumbered is
/// still named after the id it had then, and a directory walk only ever sees
/// that name.
///
/// **Free when nothing is running**, which is nearly always: the store is read,
/// no worklist comes back `running`, and not one git process is started. That
/// is what makes it affordable on a command that is otherwise store-only.
pub fn passed_by_running(store: &Store) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let running: Vec<Worklist> = store.worklists().into_iter().filter(|w| w.status().is_running()).collect();
    if running.is_empty() {
        return out;
    }
    let renamed = store.renamed_ids();
    for w in &running {
        for s in position(store, w, Reading::Landed).passed {
            let id = s.member.id;
            out.extend(renamed.iter().filter(|(_, to)| *to == id.as_str()).map(|(from, _)| from.clone()));
            out.insert(id);
        }
    }
    out
}

/// What the landing question needs and what does not change between members:
/// the project tree, the repository each project's work lands in, and the
/// record of what was renumbered into what.
///
/// A group of seven members is usually seven tasks in two or three projects,
/// and resolving one project's trunk is a root walk and two git processes. Held
/// across a group, that is three resolutions instead of twenty-one; held across
/// a whole position walk it is three for the list. Nothing in it is a cache of
/// something that changes under it inside one barrier check.
pub struct Repos {
    index: Index,
    renamed: BTreeMap<String, String>,
    seen: HashMap<String, Vec<Trunk>>,
}

#[derive(Debug, Clone)]
struct Trunk {
    dir: PathBuf,
    branch: String,
}

impl Repos {
    pub fn new(store: &Store) -> Repos {
        Repos { index: Index::new(store.projects()), renamed: store.renamed_ids(), seen: HashMap::new() }
    }

    /// Every trunk a project's work might land on, resolved once. Empty where
    /// there is nothing to ask: no root, or a root that is not a repository.
    ///
    /// **Every root, not the first.** `compound-127`'s bug was this call
    /// answering the wrong repository and doing it silently — `root_of` took
    /// the project's first root, so every barrier on `backend-audit` scanned
    /// `~/claude/compound`'s reflog for work that landed in `~/claude/wsp`.
    /// `landing` and `touched` both already loop a task's id over every name
    /// it has had (`branches`, below) to find the branch a renumbering left
    /// behind; looping the small number of roots a project has is the same
    /// shape of search, and it costs one `git worktree list` per extra root
    /// rather than a git process per member.
    fn of(&mut self, project: &str) -> Vec<Trunk> {
        if let Some(known) = self.seen.get(project) {
            return known.clone();
        }
        let roots = self.index.roots_of(project).unwrap_or_default();
        if let Some(known) = READS.with(|r| r.borrow().known_trunks(&roots)) {
            self.seen.insert(project.to_string(), known.clone());
            return known;
        }
        let found: Vec<Trunk> = roots
            .iter()
            .filter_map(|r| {
                let repo = toplevel(&util::expand(r))?;
                let dir = cmd_checkout::trunk(&repo)?;
                let branch = cmd_checkout::trunk_branch(&dir)?;
                Some(Trunk { dir, branch })
            })
            .collect();
        READS.with(|r| r.borrow_mut().remember_trunks(roots, &found));
        self.seen.insert(project.to_string(), found.clone());
        found
    }

    /// The branch names this task's work could be on, current id first.
    ///
    /// A tree made before a task was renumbered is on a branch of the old
    /// name — the same fact `cmd_checkout::checkout_dir` resolves for the
    /// directory, for the same reason it does not rename trees somebody may be
    /// standing in. Without this a renumbered member reads as having no branch,
    /// and a barrier stalls on work that is already on the trunk.
    fn branches(&self, task: &str) -> Vec<String> {
        let mut out = vec![task.to_string()];
        out.extend(self.renamed.iter().filter(|(_, to)| *to == task).map(|(from, _)| from.clone()));
        out
    }
}

/// Whether `id`'s branch holds commits its trunk has not got (`wsp-344`): the
/// tree an ending keeps. A row with no branch, no repository or nothing ahead
/// holds nothing unlanded.
pub fn holds_unlanded(store: &Store, id: &str) -> bool {
    let mut repos = Repos::new(store);
    let Some(t) = store.task_now(&repos.renamed, id) else { return false };
    matches!(landing(&mut repos, &t), Landing::Ahead { .. })
}

/// The members with a commit that is not an ancestor of its trunk, each with
/// what is off it: a branch still ahead, or a land the trunk no longer holds
/// (`wsp-1011`). A member with no repository or no commit of its own has none;
/// one the reflog cannot place is [`Overlap::unread`]'s to say.
pub fn off_trunk(store: &Store, members: &[String]) -> Vec<(String, String)> {
    let mut repos = Repos::new(store);
    let mut logs: HashMap<PathBuf, cmd_checkout::Landings> = HashMap::new();
    let mut out = Vec::new();
    for id in members {
        let Some(task) = store.task_now(&repos.renamed, id) else { continue };
        if let Landing::Ahead { commits, trunk } = landing(&mut repos, &task) {
            out.push((id.clone(), format!("{commits} commit(s) not on {trunk}")));
            continue;
        }
        let trunks = task.project.as_deref().map(|p| repos.of(p)).unwrap_or_default();
        let gone = trunks.iter().find_map(|trunk| {
            let log = logs.entry(trunk.dir.clone()).or_insert_with(|| cmd_checkout::Landings::read(&trunk.dir, &trunk.branch));
            repos
                .branches(&task.id)
                .iter()
                .flat_map(|b| log.tips(b))
                .find(|tip| git(&trunk.dir, &["merge-base", "--is-ancestor", tip, &trunk.branch]).is_none())
                .map(|tip| format!("landed {}, which {} no longer holds", &tip[..tip.len().min(12)], trunk.branch))
        });
        if let Some(why) = gone {
            out.push((id.clone(), why));
        }
    }
    out
}

/// Whether a member's work is on the trunk.
fn landing(repos: &mut Repos, t: &Task) -> Landing {
    landing_and_tip(repos, t).0
}

/// [`landing`], and the branch's tip commit where the branch is ahead — what a
/// ready line is compared with.
fn landing_and_tip(repos: &mut Repos, t: &Task) -> (Landing, Option<String>) {
    let Some(project) = t.project.as_deref() else { return (Landing::NoRepo, None) };
    let trunks = repos.of(project);
    if trunks.is_empty() {
        return (Landing::NoRepo, None);
    }

    // Every trunk the project could mean, every name the task could be under
    // in each — a project with two roots and a renumbered task is the product
    // of both loops, and neither alone finds a tree cut under the old id in
    // the repository the new id's work actually landed in.
    //
    // Asked before it is compared, and this is the state `ahead()` alone does
    // not have: on a branch that does not exist it reports nothing outstanding,
    // which is indistinguishable from landed. The form is `ensure`'s, which is
    // what creates the branch in the first place.
    let hits: Vec<(Trunk, String)> = trunks
        .iter()
        .filter_map(|trunk| {
            let branch = repos.branches(&t.id).into_iter().find(|b| branch_tip(&trunk.dir, b).is_some())?;
            Some((trunk.clone(), branch))
        })
        .collect();
    // The one holding work first: the row's tree in one repository stays level
    // with its trunk while the work is on another repository's branch.
    let hit = hits.iter().find(|(trunk, branch)| commits_ahead(trunk, branch) > 0).or(hits.first()).cloned();
    let Some((trunk, branch)) = hit else {
        return (Landing::NoBranch, None);
    };

    // And this is the state `ahead()` alone does not have either: an empty
    // answer on a branch that exists is landed work and is equally a branch cut
    // at the trunk tip and never committed to, which is every member of a group
    // between `wsp spawn` and its first commit. Neither this nor `NoBranch` is
    // a verdict; `Standing::finished` settles both against the store.
    match commits_ahead(&trunk, &branch) {
        0 => (Landing::Nothing, None),
        commits => {
            let tip = branch_tip(&trunk.dir, &branch);
            // Squashed or rebased onto the remote's trunk (`wsp-350`).
            if tip.as_deref().is_some_and(|tip| crate::lands::covers(t, tip)) {
                return (Landing::Nothing, None);
            }
            (Landing::Ahead { commits, trunk: trunk.branch }, tip)
        }
    }
}

/// What the daemon's repair tick has already read (`wsp-769`). It is on only
/// between [`tick_reads`] and the guard's drop; outside that every question
/// below goes to git as it always did.
///
/// Three things are kept, each by what could change it:
/// * the branch tips of a repository, **once per tick** — one
///   `for-each-ref`, which answers both "does the branch exist" and "where is
///   its tip" for every member of every list;
/// * how far a branch is ahead of the trunk, **by the two tips**, so a tick
///   in which no ref moved asks git nothing more;
/// * where a project's roots resolve to, **by the roots**.
#[derive(Default)]
struct Reads {
    on: bool,
    heads: HashMap<PathBuf, Option<HashMap<String, String>>>,
    ahead: HashMap<(PathBuf, String, String, String, String), usize>,
    trunks: HashMap<Vec<String>, Vec<Trunk>>,
}

impl Reads {
    fn known_trunks(&self, roots: &[String]) -> Option<Vec<Trunk>> {
        if !self.on || roots.is_empty() {
            return None;
        }
        self.trunks.get(roots).cloned()
    }

    fn remember_trunks(&mut self, roots: Vec<String>, found: &[Trunk]) {
        if self.on && !roots.is_empty() && !found.is_empty() {
            self.trunks.insert(roots, found.to_vec());
        }
    }
}

thread_local! {
    static READS: std::cell::RefCell<Reads> = std::cell::RefCell::new(Reads::default());
}

/// Held for the length of one repair tick.
pub struct TickReads;

/// Start reading through the tick's memory: the branch tips are read afresh
/// the first time each repository is asked about.
pub fn tick_reads() -> TickReads {
    READS.with(|r| {
        let mut r = r.borrow_mut();
        r.on = true;
        r.heads.clear();
        if r.ahead.len() > 4096 {
            r.ahead.clear();
        }
    });
    TickReads
}

impl Drop for TickReads {
    fn drop(&mut self) {
        READS.with(|r| {
            let mut r = r.borrow_mut();
            r.on = false;
            r.heads.clear();
        });
    }
}

/// Something in the tick may have moved a ref (a spawn, a land): the tips are
/// read again at the next question.
pub fn refs_moved() {
    READS.with(|r| r.borrow_mut().heads.clear());
}

/// Every local branch of a repository and its tip, once per tick; `None` where
/// the tick's memory is off or git could not say.
fn heads_of(dir: &std::path::Path) -> Option<HashMap<String, String>> {
    if let Some(known) = READS.with(|r| {
        let r = r.borrow();
        r.on.then(|| r.heads.get(dir).cloned())
    }) {
        if let Some(known) = known {
            return known;
        }
        let read = git(dir, &["for-each-ref", "--format=%(refname) %(objectname)", "refs/heads"]).map(|out| {
            out.lines().filter_map(|l| l.split_once(' ')).map(|(n, o)| (n.to_string(), o.trim().to_string())).collect()
        });
        READS.with(|r| r.borrow_mut().heads.insert(dir.to_path_buf(), read.clone()));
        return read;
    }
    None
}

/// The tip of `refs/heads/<branch>` as `git rev-parse` prints it, or `None`
/// where there is no such branch.
fn branch_tip(dir: &std::path::Path, branch: &str) -> Option<String> {
    let spec = format!("refs/heads/{branch}");
    match heads_of(dir) {
        Some(heads) => heads.get(&spec).map(|o| format!("{o}\n")),
        None => git(dir, &["rev-parse", "--verify", "--quiet", &spec]),
    }
}

/// `cmd_checkout::ahead(..).len()`, remembered by the two tips it was asked at.
fn commits_ahead(trunk: &Trunk, branch: &str) -> usize {
    let key = heads_of(&trunk.dir).and_then(|h| {
        let t = h.get(&format!("refs/heads/{}", trunk.branch))?;
        let b = h.get(&format!("refs/heads/{branch}"))?;
        Some((trunk.dir.clone(), trunk.branch.clone(), branch.to_string(), t.clone(), b.clone()))
    });
    if let Some(n) = key.as_ref().and_then(|k| READS.with(|r| r.borrow().ahead.get(k).copied())) {
        return n;
    }
    let n = cmd_checkout::ahead(&trunk.dir, &trunk.branch, branch).len();
    if let Some(k) = key {
        READS.with(|r| r.borrow_mut().ahead.insert(k, n));
    }
    n
}

/// Whether a task is a member of a group wsp runs a verifier for — a running
/// list's group with an `agent:` line. These are the rows `wsp review` marks
/// ready rather than leaving to their own agent's `wsp land`.
pub fn verified_by_a_run(store: &Store, task: &str) -> bool {
    Running::read(store).of(task).is_some_and(|p| p.run)
}

/// The commit a member's work is on the trunk at, and the trunk it is on, for
/// a member named by the worklist's own text — or `None` while any of it is
/// still outstanding.
///
/// **Only a branch the row's work reached answers**
/// ([`cmd_checkout::committed_on`]). One cut at the trunk tip and never
/// committed on is level with the trunk too, and its tip is the trunk's: a row
/// with no commit, or whose work is on another repository's branch, would be
/// recorded as landed there. A branch ahead in any repository is outstanding.
///
/// **The branch's own tip, not the trunk's.** `wsp land` fast-forwards, so on
/// every landing `wsp` performs the two are the same value; on a landing
/// performed by anything else the branch's tip is still the right answer,
/// because it is the commit *this member* reached the trunk with. Reading the
/// trunk instead names whatever reached it last, which on a busy run is another
/// member's work — and a re-verify keyed on that would fire on somebody else's
/// commit.
///
/// Through `Store::task_now` for the reason `touched` is: expanding a
/// renumbering needs the *current* id, and the worklist's older name expands to
/// nothing and would answer about a repository the work is not in.
///
/// **`ahead()`, not `cmd_checkout::unlanded`.** A squash-merged tip is not a
/// commit on the trunk, so there is none to answer with; and the "· merged" note
/// that would cover it is on a landing line, which the one caller
/// (`repair`'s unrecorded landing) already passes the row by for.
pub fn landed_at_of(store: &Store, id: &str) -> Option<(String, String)> {
    let mut repos = Repos::new(store);
    let task = store.task_now(&repos.renamed, id)?;
    let trunks = task.project.as_deref().map(|p| repos.of(p)).unwrap_or_default();
    let names = repos.branches(&task.id);
    let row: Vec<&str> = names.iter().map(String::as_str).collect();
    let mut landed = None;
    for trunk in trunks {
        for branch in &names {
            let spec = format!("refs/heads/{branch}");
            if git(&trunk.dir, &["rev-parse", "--verify", "--quiet", &spec]).is_none() {
                continue;
            }
            if !cmd_checkout::ahead(&trunk.dir, &trunk.branch, &branch).is_empty() {
                return None;
            }
            if landed.is_none() && cmd_checkout::committed_on(&trunk.dir, branch, &row) {
                let tip = git(&trunk.dir, &["rev-parse", &spec])?;
                landed = Some((tip.trim().to_string(), trunk.branch.clone()));
            }
        }
    }
    landed
}

// ---- where a task sits in a run -----------------------------------------
//
// Membership rather than progress, and the routing step in front of
// `crate::governors::seat_for`. Appended as one block: `worklist-005` and
// `worklist-006` are both adding to this file in the same group, and two
// blocks at the end of it merge where two sets of interleaved edits do not.

/// Where a task sits in a running worklist: which list, and which of its
/// groups.
///
/// **Membership, not progress.** `group` is the ordinal of the group this task
/// is a member of, which is what `group 2 of 4` on a task reads off, where
/// [`position`] answers the different question of which group the *run* has
/// got to. The two are the same number only while the front of the queue is
/// what is being worked, and a reader looking at one task wants the first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Placing {
    /// The slug, which is also the scope its seat is keyed on — see
    /// [`crate::governors::seat_for`], whose first step is this.
    pub list: String,
    /// 1-based, because it is the number printed and the number typed.
    pub group: usize,
    pub of: usize,
    /// The group has an `agent:` line: wsp runs it, and starts a verifier that
    /// lands each member.
    pub run: bool,
}

/// Where a list stands: the project whose governor its own seat answers to,
/// and which of the three answers it came from.
///
/// **A list sits under its project's governor, not beside it** — Ed,
/// 2026-10-09, `wsp-263` (compound-407 d1 Q4). `wsp-202` made a list wsp runs
/// its own post and left nothing above it, so a stalled or asking list seat
/// went straight to everyone, past the custodian of the project the work was
/// for; Ed named that flat shape as a cause of coordination problems. The post
/// is still the list's own — this is only where it *answers to*.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Home {
    pub project: String,
    pub from: HomeFrom,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HomeFrom {
    /// `project:` on the list: `new -p` or `edit --project`.
    Stated,
    /// The deepest project every member stands in, itself or under it.
    Members,
    /// `made_in:` — the project the seat that made the list stood in.
    Maker,
}

impl HomeFrom {
    pub fn as_str(self) -> &'static str {
        match self {
            HomeFrom::Stated => "stated",
            HomeFrom::Members => "members",
            HomeFrom::Maker => "maker",
        }
    }
}

/// A list's home, with each member's project read through `project_of` —
/// `None` for a member nobody can find, which is passed over, and
/// `Some(None)` for one in no project, which no project is shared by.
///
/// **Read, not written, for the members' answer.** A list with no stated home
/// follows its members as they are added, and every list made before this row
/// — none of which says `project:` — has one the moment it is read. Writing it
/// at `add` would freeze the first member's answer into a list that later
/// grew past it.
///
/// "Every member shares" in a hierarchy is the deepest project that is the
/// member's own or above it, for every member: a list across `wsp/render` and
/// `wsp/data` stands in `wsp`, which is the one custodian that answers for
/// both.
pub fn home_with(w: &Worklist, index: &Index, project_of: impl Fn(&str) -> Option<Option<String>>) -> Option<Home> {
    if let Some(p) = &w.project {
        return Some(Home { project: p.clone(), from: HomeFrom::Stated });
    }
    let mut shared: Option<Vec<String>> = None;
    for m in w.groups().iter().flat_map(|g| g.members.clone()) {
        let Some(project) = project_of(&m) else { continue };
        let Some(project) = project else {
            shared = Some(Vec::new());
            break;
        };
        let chain: Vec<String> = std::iter::once(project.clone()).chain(index.ancestors(&project)).collect();
        shared = Some(match shared {
            None => chain,
            Some(so_far) => so_far.into_iter().filter(|p| chain.contains(p)).collect(),
        });
    }
    if let Some(p) = shared.and_then(|c| c.into_iter().next()) {
        return Some(Home { project: p, from: HomeFrom::Members });
    }
    w.made_in.as_ref().map(|p| Home { project: p.clone(), from: HomeFrom::Maker })
}

/// [`home_with`] off the store: each member's own file, and the archive for a
/// member that has been archived since — a list that has run is mostly those.
/// The archive is read once, and only if a member is not live.
pub fn home(store: &Store, w: &Worklist) -> Option<Home> {
    let index = Index::new(store.projects());
    let archive = std::cell::OnceCell::new();
    home_with(w, &index, |id| {
        let t = store.task(id).or_else(|| {
            archive.get_or_init(|| store.archived_tasks()).iter().rev().find(|t: &&Task| t.id == id).cloned()
        })?;
        Some(t.project)
    })
}

/// The home of a scope that is a list, and `None` for one that is not —
/// so a caller holding only a governor's scope can ask without knowing which
/// of the one key space's two kinds it holds.
pub fn home_of_scope(store: &Store, scope: &str) -> Option<String> {
    store.worklist(scope).and_then(|w| home(store, &w)).map(|h| h.project)
}

/// Every list's home, of lists and tasks already in hand — the watch's tick
/// and `wip` have both read them, and a member's project is all this asks of
/// a task. Live tasks only: a list that routes is a list whose members are.
pub fn homes<'a>(lists: impl IntoIterator<Item = &'a Worklist>, tasks: &[Task], index: &Index) -> BTreeMap<String, String> {
    let by_id: HashMap<&str, &Option<String>> = tasks.iter().map(|t| (t.id.as_str(), &t.project)).collect();
    lists
        .into_iter()
        .filter_map(|w| {
            let h = home_with(w, index, |id| by_id.get(id).map(|p| (*p).clone()))?;
            Some((w.id.clone(), h.project))
        })
        .collect()
}

/// Every task in a *running* worklist, and where each one sits.
///
/// One read of `worklists/`, asked per task afterwards. Routing wants it once
/// per raised hand and `wsp flag` once per row, and a lookup that opened the
/// directory again for every question would read the same handful of files a
/// hundred times to answer `None` a hundred times.
///
/// **The ordinary state is empty and costs a failed `read_dir`.** That is the
/// same bargain the governors map already makes — no seats anywhere is one
/// missing file and every behaviour unchanged — and it is what lets the step
/// this feeds sit in front of routing without being paid for by a tree that
/// has never made a worklist.
///
/// **Only running lists are in it.** A draft or held list is a plan, and a task
/// may be in as many plans as somebody cares to write; it is the *run* that
/// gives one of them a claim on where a raised hand goes. A task that somehow
/// appears in two running lists answers with the first in slug order rather
/// than with neither — the verbs are what stop that happening, and a routing
/// question asked at 3am wants an answer, not a diagnosis.
///
/// [`Default`] is the ordinary state spelled out: nothing running, every
/// answer `None`. It is what a caller composing against a fixture wants and
/// what a store with no `worklists/` reads as.
#[derive(Default, Clone)]
pub struct Running {
    at: BTreeMap<String, Placing>,
    /// The slugs of the running lists, for a row that is spawned by a list
    /// without being a member of it ([`Running::list_for`]).
    lists: std::collections::BTreeSet<String>,
    /// The group each running list stands at, 1-based, and absent for a list
    /// every barrier of which has been crossed. [`position`]'s `at`, read off
    /// the verdicts alone — see [`Running::in_front`].
    fronts: BTreeMap<String, usize>,
}

impl Running {
    pub fn read(store: &Store) -> std::rc::Rc<Running> {
        store.derived_from_worklists(Running::over)
    }

    /// The same reading, of lists already in hand — `wsp wip` has read them
    /// once for its barrier checks and asks this of the same ones.
    pub fn over(worklists: &[Worklist]) -> Running {
        let mut at: BTreeMap<String, Placing> = BTreeMap::new();
        let mut lists = std::collections::BTreeSet::new();
        let mut fronts: BTreeMap<String, usize> = BTreeMap::new();
        for w in worklists.iter().filter(|w| w.status().is_running()) {
            lists.insert(w.id.clone());
            let groups = w.groups();
            let crossed = floor(&groups);
            if crossed < groups.len() {
                fronts.insert(w.id.clone(), crossed + 1);
            }
            for (i, g) in groups.iter().enumerate() {
                for m in &g.members {
                    at.entry(m.clone()).or_insert(Placing {
                        list: w.id.clone(),
                        group: i + 1,
                        of: groups.len(),
                        run: g.policy().is_some(),
                    });
                }
            }
        }
        Running { at, lists, fronts }
    }

    pub fn of(&self, task: &str) -> Option<&Placing> {
        self.at.get(task)
    }

    /// Whether a task is a member of the group its run stands at — the group
    /// whose barrier is the next one to be crossed.
    ///
    /// **Membership is not obligation, and this is the difference.** A member
    /// of group 2 is in the list from the moment it is written, but nobody
    /// owes it anything until barrier 1 is passed: it cannot be started, and
    /// a seat sitting still in front of it is a seat waiting on the barrier,
    /// which is the cycle's to read. `wsp-224`: the watch counted wsp-218,
    /// group 2 of wsp-unattended-2, as owed by the seat while group 1 was
    /// still being verified, and paged everybody about a seat that was right
    /// to be still.
    ///
    /// The verdict floor and not [`position`] itself, which reads every member
    /// of every group behind it and, under the landed reading, starts git per
    /// member. The two agree on `at` for every running list by construction —
    /// it is the same [`floor`] — and differ only in what they carry beside
    /// it. A member of a group already crossed answers false: what is left
    /// there is [`Position::slipped`]'s to name, not a debt the run owes.
    pub fn in_front(&self, task: &str) -> bool {
        self.at.get(task).is_some_and(|p| self.fronts.get(&p.list) == Some(&p.group))
    }

    /// The group a running list stands at, and `None` past its last barrier.
    pub fn front(&self, list: &str) -> Option<usize> {
        self.fronts.get(list).copied()
    }

    /// The list a task is in, which is the only half routing needs.
    pub fn list_of(&self, task: &str) -> Option<&str> {
        self.at.get(task).map(|p| p.list.as_str())
    }

    /// The running list a *row* answers to: a member, the verifier of a member,
    /// or the barrier row a list spawned for one of its groups.
    ///
    /// **[`Running::list_of`] is the membership question and this is the
    /// routing one, and the difference is the two rows a list spawns without
    /// listing.** A barrier seat is not a member of the list that started it,
    /// and neither is a verifier — it hangs under the member it checks — so a
    /// walk keyed on membership started them at their project and stepped past
    /// the group's governor to whoever sat above it (`wsp-165`: a barrier's
    /// `wsp ask` reached `tooling`, whose seat was empty). They are spawned by
    /// the list and are answered for by it, which is the sentence the walk
    /// already says about a member.
    ///
    /// Every question *who answers for this row* asks this one; the callers
    /// that mean membership — what the cap counts, what a list's own group
    /// shows — keep asking [`Running::list_of`].
    pub fn list_for(&self, task: &crate::model::Task) -> Option<&str> {
        if let Some(l) = self.list_of(&task.id) {
            return Some(l);
        }
        let under = match task.tags.iter().any(|g| g == crate::cycle::VERIFY_TAG) {
            true => task.parent.as_deref().and_then(|p| self.list_of(p)),
            false => None,
        };
        under.or_else(|| {
            let slug = crate::cycle::barrier_list(task)?;
            self.lists.get(slug).map(String::as_str)
        })
    }
}

/// Where the run is up to, for a caller that has a slug rather than a record —
/// the seat line's half of [`Running`].
///
/// `None` where the slug is not a worklist, and where it is one that is not
/// running: a seat may be taken on a list before it starts, and a list that has
/// not started is not anywhere yet.
///
/// [`Reading::Settled`] because this is a *reading* verb's line. The landed
/// reading is a git process per member and belongs to the barrier, which is the
/// one caller whose answer has to be a fact rather than a view.
pub fn running_position(store: &Store, list: &str) -> Option<Position> {
    let w = store.worklist(list).filter(|w| w.status().is_running())?;
    Some(position(store, &w, Reading::Settled))
}

// ---- what a group that has just landed touched ---------------------------

/// Which members of a group put their hands on the same file.
///
/// Empty is the ordinary answer and it is the one worth having: it is the
/// composition rule holding, said as an observation rather than as an absence.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Overlap {
    /// One entry per file more than one member changed, and who changed it.
    /// Sorted by file, so two runs of the same group read the same.
    pub shared: Vec<(String, Vec<String>)>,
    /// Members whose change could not be read back at all — see
    /// [`cmd_checkout::Landings`], which distinguishes "changed nothing" from
    /// "nobody knows".
    ///
    /// **Named rather than dropped**, and that is the whole reason this field
    /// exists. A member nobody could read contributes no overlaps, so silently
    /// skipping it turns "we could not look" into "we looked and it was clean"
    /// — which is the `batch`'s absence-as-evidence, produced by the very
    /// report written to replace it.
    pub unread: Vec<String>,
}

/// What the members of a group that has just landed put on the trunk, and
/// where two of them touched the same file.
///
/// **One walk, two answers.** The barrier wants the per-member record — what
/// each member's newest land put on the trunk, written into the group before
/// the sweep deletes the branch that was the only other place it lived — and
/// it wants the same-file report. Both are read off the one reflog walk this
/// function runs, so no caller re-derives either half, and nothing can
/// disagree with the other half of what the same call returned.
///
/// There was a thin `overlaps` wrapper here returning only [`Touched::overlap`]
/// (`worklist-ui-003`). It is gone rather than given a caller: once `next`
/// printed the barrier's evidence it printed the whole of [`Touched`] — the
/// receipt beside the report, exactly as `go` does — so no caller wanted the
/// overlap half alone, and a second name for one walk with no caller outside
/// the tests warned in every release build.
///
/// **Feedback on how the group was composed, not a check on it.** Mutual
/// exclusion is deliberately not machinery in this design — it is the rule
/// *do not put two tasks that touch the same file in one group*, which is
/// advice to whoever composes the next group. This is the one thing that stops
/// that advice being taken on faith: the `batch` ran fifteen agents with zero
/// land-time conflicts, which is evidence of nothing, because an absence cannot
/// be acted on. A named pair of members and the file they shared can be.
///
/// It arrives at the barrier because that is when the next group is being
/// composed, and it is read off the trunk's reflog rather than out of the
/// trees or off the branches, so it answers just as well after the sweep as
/// before it — and after the despawn that ends a member, which is the state it
/// was silently blind to until `worklist-024`.
///
/// One `git reflog` per repository — a group's members are routinely in two or
/// three — and one `git diff --name-only` per *land*, which is one per member
/// for all but the member that landed twice. That is the cost the design
/// priced, and it did not move much when the arity did.
pub fn touched(store: &Store, members: &[String]) -> Touched {
    let mut repos = Repos::new(store);
    let mut logs: HashMap<PathBuf, cmd_checkout::Landings> = HashMap::new();
    let mut touched: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut out = Touched::default();

    for id in members {
        // Through `Store::task_now`, because these are the raw member ids out
        // of the worklist's own text and a renumbered one is not at the path
        // it names. It is also what makes the branch search below work: that
        // expands the *current* id backwards into the names a tree may have
        // been cut under, so asking it with the worklist's older name gives it
        // nothing to expand and misses the branch under the newer one.
        //
        // No project, no root, or no repository is not a member that could not
        // be read: it is design-only work with nothing to look in, and it is
        // passed over exactly as the sweep passes over it. It still gets an
        // entry in `landed` — the record is one entry per member, and an
        // absent entry would make the count drawn from it overstate coverage.
        let Some(task) = store.task_now(&repos.renamed, id) else {
            out.landed.push(Landed { member: id.clone(), commit: None, files: Vec::new(), no_commit: false });
            continue;
        };
        let trunks = task.project.as_deref().map(|p| repos.of(p)).unwrap_or_default();
        if trunks.is_empty() {
            out.landed.push(Landed { member: id.clone(), commit: None, files: Vec::new(), no_commit: false });
            continue;
        }
        // The branch is asked for under every name the task has had, in every
        // trunk the project could mean — `Repos::branches` for the reason a
        // renumbered task's tree is on a branch of the old id, and every trunk
        // for the reason `landing` loops it too: `compound-127`'s bug was this
        // walk running against one repository's reflog while the entry it
        // wanted was in the other.
        //
        // **Every name, not the first one that answers.** A task renumbered
        // between two lands has one land under each name, and stopping at the
        // first reads the newer and drops the older — the same "one is all
        // there is" mistake `placed` had within a single name, one level up.
        // A name that never landed answers `None` here legitimately, because
        // it is a name and not a claim, so it is *no* name across every trunk
        // and every branch that means nobody could place the member.
        let mut files: BTreeSet<String> = BTreeSet::new();
        let mut placed: Option<String> = None;
        for trunk in &trunks {
            let log = logs
                .entry(trunk.dir.clone())
                .or_insert_with(|| cmd_checkout::Landings::read(&trunk.dir, &trunk.branch));
            for b in repos.branches(&task.id) {
                if let Some(p) = log.placed(&trunk.dir, &b) {
                    placed = placed.or(Some(p.commit));
                    files.extend(p.files);
                }
            }
        }
        match &placed {
            Some(commit) => out.landed.push(Landed {
                member: id.clone(),
                commit: Some(commit.clone()),
                files: files.iter().cloned().collect(),
                no_commit: false,
            }),
            // **Nothing to place, by its own account** (`wsp-777`): a measure,
            // install or investigate row whose submission said it had nothing
            // to land. The reflog has no land of it because there was none, and
            // calling that unread put "could not be read back off the trunk" in
            // front of daemon-ticks' last barrier over wsp-771, a sample.
            None if crate::repair::landed_nothing(&task) => {
                out.landed.push(Landed { member: id.clone(), commit: None, files: Vec::new(), no_commit: true });
            }
            // The honest half, in both records: `unread` says it in words where
            // the report is printed, and `commit: None` says it in kind where
            // the record is kept — neither turns "we could not look" into "we
            // looked and it was clean".
            None => {
                out.overlap.unread.push(id.clone());
                out.landed.push(Landed { member: id.clone(), commit: None, files: Vec::new(), no_commit: false });
            }
        }
        for f in files {
            touched.entry(f).or_default().push(id.clone());
        }
    }

    out.overlap.shared = touched.into_iter().filter(|(_, who)| who.len() > 1).collect();
    out
}

/// What the members of a group that has just landed put on the trunk: one
/// [`Landed`] entry per member, and the overlap report beside it. See
/// [`touched`], which is the one walk both come from, and
/// `cmd_worklist::touched_lines`, which is the one shape both barrier verbs —
/// `go` after passing it, `next` while it stands shut — print.
#[derive(Debug, Default)]
pub struct Touched {
    pub landed: Vec<Landed>,
    pub overlap: Overlap,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Project, Worklist};
    use std::path::Path;
    use wsp_base::calls::Command;

    /// [`Store::running`] answers again from its memo while no list has moved,
    /// and derives afresh the moment one has — including a list written by
    /// hand, which nothing in this process was told about.
    #[test]
    fn running_is_remembered_until_a_list_moves() {
        let store = crate::testkit::store("running-memo");
        store.save_worklist(&Worklist::new("l", "a list")).unwrap();
        let first = Running::read(&store);
        assert!(std::rc::Rc::ptr_eq(&first, &Running::read(&store)), "nothing moved and it was derived again");

        let path = store.worklist_path("l");
        let text = std::fs::read_to_string(&path).unwrap();
        std::fs::write(&path, text.replace("a list", "a list, edited by hand")).unwrap();
        assert!(!std::rc::Rc::ptr_eq(&first, &Running::read(&store)), "a hand edit was answered from the memo");

        std::fs::remove_file(&path).unwrap();
        let after = Running::read(&store);
        assert!(!std::rc::Rc::ptr_eq(&first, &after));
        assert!(std::rc::Rc::ptr_eq(&after, &Running::read(&store)));

        let _ = std::fs::remove_dir_all(&store.root);
    }

    /// A store of its own, a repository beside it, and the project pointing at
    /// the second — which is what the landing question walks. The process is
    /// pointed at the store as well: `Repos` reads `ids.json` through it and
    /// `checkout_dir`'s renumbering rule reads the ambient one. See
    /// [`crate::util::isolated`].
    fn scratch(tag: &str) -> (util::Isolated, Store, PathBuf) {
        let env = util::isolated(&format!("wl-{tag}"));
        let store = Store::at(env.home(), env.state());
        store.ensure_dirs().unwrap();

        let repo = env.path("repo");
        std::fs::create_dir_all(&repo).unwrap();
        crate::testkit::repo(&repo);
        std::fs::write(repo.join("kept.txt"), "one\n").unwrap();
        git_run(&repo, &["add", "kept.txt"]);
        git_run(&repo, &["commit", "--quiet", "-m", "first"]);

        let mut p = Project::new("wsp");
        p.roots = vec![repo.display().to_string()];
        store.save_project(&p).unwrap();

        (env, store, repo)
    }

    fn git_run(dir: &Path, args: &[&str]) {
        let out = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .env_remove("GIT_INDEX_FILE")
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@t")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@t")
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    }

    /// The same run, where the answer matters: the trunk value a step left
    /// behind, for an assertion that wants to name it.
    fn git_out(dir: &Path, args: &[&str]) -> String {
        let out = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .env_remove("GIT_INDEX_FILE")
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@t")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@t")
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8(out.stdout).unwrap().trim().to_string()
    }

    fn task(store: &Store, id: &str, status: &str) {
        let mut t = Task::new(id, id);
        t.project = Some("wsp".into());
        t.status_raw = status.into();
        store.save_task(&t).unwrap();
    }

    /// A tree on a branch of the task's name with one commit in it, which is
    /// what an agent that has committed and not landed leaves behind.
    fn committed(repo: &Path, id: &str) -> PathBuf {
        let dir = repo.join(cmd_checkout::WORKTREES).join(id);
        let from = cmd_checkout::trunk_branch(repo).expect("the repository is on a branch");
        git_run(repo, &["worktree", "add", "--quiet", "-b", id, &dir.display().to_string(), &from]);
        std::fs::write(dir.join(format!("{id}.txt")), "mine\n").unwrap();
        git_run(&dir, &["add", "."]);
        git_run(&dir, &["commit", "--quiet", "-m", id]);
        dir
    }

    /// A tree on a branch of the task's name with **nothing committed on it**,
    /// which is what `wsp checkout` leaves and what every member of a group
    /// looks like between its spawn and its first commit.
    ///
    /// The one state a fixture does not build by accident, and the reason this
    /// helper exists next to `committed`: `worklist-007` drove all four
    /// landings twice against fixtures whose branches all had commits on them,
    /// and the defect that opened every barrier early was invisible in both
    /// passes.
    fn spawned(repo: &Path, id: &str) -> PathBuf {
        let dir = repo.join(cmd_checkout::WORKTREES).join(id);
        let from = cmd_checkout::trunk_branch(repo).expect("the repository is on a branch");
        git_run(repo, &["worktree", "add", "--quiet", "-b", id, &dir.display().to_string(), &from]);
        dir
    }

    fn land(repo: &Path, id: &str) {
        git_run(repo, &["merge", "--ff-only", "--quiet", id]);
    }

    /// A list that is **running**, because that is what the barrier walk is a
    /// walk over. A draft has no barrier behind any of its groups and takes the
    /// other arm of [`position`] entirely, so the tests that are about a plan
    /// rather than a run say `Draft` out loud.
    fn list(groups: &str) -> Worklist {
        let mut w = Worklist::new("batch", "Overnight batch");
        w.body = format!("## Groups\n{groups}");
        w.set_status(crate::model::WorklistStatus::Running);
        w
    }

    /// A barrier somebody passed, written the way `wsp worklist go` writes it.
    /// The one written fact the position reads, so a test that wants the run to
    /// have got past a group has to say that a person took it past.
    fn passed(w: &mut Worklist, n: usize, said: &str) {
        let mut groups = w.groups();
        groups[n - 1].verdict = format!("2026-08-20T09:00:00Z {said}");
        w.set_groups(&groups);
    }

    /// The one piece of feedback the composition rule ever gets, proved against
    /// real branches that have already landed — which is the only state it is
    /// ever asked in, and the state where the graph no longer holds the answer.
    ///
    /// Three members: two that share a file and one that does not, with an
    /// unrelated commit landing on the trunk in the middle and every branch
    /// rebased on the way in. That is the arrangement the reflog reading exists
    /// for, and the arrangement a merge base cannot answer.
    #[test]
    fn a_group_that_has_landed_says_which_of_its_members_put_hands_on_one_file() {
        let (_env, store, repo) = scratch("overlap");
        // Room in the file, so two members can share it and still rebase clean.
        // A conflict is the other outcome of the same fact and it stops the
        // land rather than reaching this.
        std::fs::write(repo.join("shared.txt"), "1\n2\n3\n4\n5\n6\n7\n8\n9\n10\n").unwrap();
        git_run(&repo, &["add", "shared.txt"]);
        git_run(&repo, &["commit", "--quiet", "-m", "shared"]);

        for (id, line) in [("wsp-1", 0usize), ("wsp-2", 9)] {
            task(&store, id, "review");
            let dir = committed(&repo, id);
            let mut lines: Vec<String> =
                std::fs::read_to_string(dir.join("shared.txt")).unwrap().lines().map(String::from).collect();
            lines[line] = id.to_string();
            std::fs::write(dir.join("shared.txt"), lines.join("\n") + "\n").unwrap();
            git_run(&dir, &["commit", "--quiet", "--all", "--message", "shared"]);
        }
        task(&store, "wsp-3", "review");
        committed(&repo, "wsp-3");
        // Somebody else's work, landing between two of the group's members.
        std::fs::write(repo.join("theirs.txt"), "not ours\n").unwrap();
        git_run(&repo, &["add", "theirs.txt"]);
        git_run(&repo, &["commit", "--quiet", "-m", "theirs"]);
        for id in ["wsp-1", "wsp-3", "wsp-2"] {
            git_run(&repo.join(cmd_checkout::WORKTREES).join(id), &["rebase", "--quiet", "master"]);
            land(&repo, id);
        }
        // A member with a repository to look in and no branch in it: nothing
        // ran for it, and what it changed is unknown rather than nothing.
        task(&store, "wsp-4", "review");

        let o = touched(&store, &["wsp-1".into(), "wsp-2".into(), "wsp-3".into(), "wsp-4".into()]).overlap;
        assert_eq!(
            o.shared,
            vec![("shared.txt".to_string(), vec!["wsp-1".to_string(), "wsp-2".to_string()])],
            "the file two of them shared, and only that file"
        );
        assert_eq!(o.unread, ["wsp-4"], "and the one nobody could place is named, not dropped");
    }

    /// The other half of the same walk: per member, the merge commit and every
    /// file its lands put on the trunk. This is what `go` writes into the group
    /// before the sweep deletes the branch that was the only other place the
    /// association lived, so it is proved against real branches that have
    /// already landed — with an unrelated commit between two members, and a
    /// member whose tree was swept underneath it.
    #[test]
    fn the_record_names_the_commit_and_files_each_member_put_on_the_trunk() {
        let (_env, store, repo) = scratch("record");
        std::fs::write(repo.join("shared.txt"), "1\n2\n3\n4\n5\n6\n7\n8\n9\n10\n").unwrap();
        git_run(&repo, &["add", "shared.txt"]);
        git_run(&repo, &["commit", "--quiet", "-m", "shared"]);

        for (id, line) in [("wsp-1", 0usize), ("wsp-2", 9)] {
            task(&store, id, "review");
            let dir = committed(&repo, id);
            let mut lines: Vec<String> =
                std::fs::read_to_string(dir.join("shared.txt")).unwrap().lines().map(String::from).collect();
            lines[line] = id.to_string();
            std::fs::write(dir.join("shared.txt"), lines.join("\n") + "\n").unwrap();
            git_run(&dir, &["commit", "--quiet", "--all", "--message", "shared"]);
        }
        task(&store, "wsp-3", "review");
        committed(&repo, "wsp-3");
        // Somebody else's work landing in between — the trunk tip moves under
        // the group, and each member's record must still be its own.
        std::fs::write(repo.join("theirs.txt"), "not ours\n").unwrap();
        git_run(&repo, &["add", "theirs.txt"]);
        git_run(&repo, &["commit", "--quiet", "-m", "theirs"]);

        let mut tips = HashMap::new();
        for id in ["wsp-1", "wsp-3", "wsp-2"] {
            git_run(&repo.join(cmd_checkout::WORKTREES).join(id), &["rebase", "--quiet", "master"]);
            land(&repo, id);
            tips.insert(id, git_out(&repo, &["rev-parse", "master"]));
        }
        task(&store, "wsp-4", "review"); // no branch: nothing ever ran for it

        let t = touched(&store, &["wsp-1".into(), "wsp-2".into(), "wsp-3".into(), "wsp-4".into()]);
        assert_eq!(
            t.landed.iter().map(|e| e.member.as_str()).collect::<Vec<_>>(),
            ["wsp-1", "wsp-2", "wsp-3", "wsp-4"],
            "one entry per member, in member order"
        );
        assert_eq!(
            t.landed[0].commit.as_deref(),
            Some(tips["wsp-1"].as_str()),
            "the commit is the trunk value this member's land put there"
        );
        assert_eq!(
            t.landed[1].commit.as_deref(),
            Some(tips["wsp-2"].as_str()),
            "and the newest tip, not whichever landed first"
        );
        assert!(t.landed[0].files.contains(&"shared.txt".to_string()), "{:?}", t.landed[0].files);
        assert_eq!(t.landed[2].files, ["wsp-3.txt"], "a member's own files and nobody else's");
        assert_eq!(
            t.landed[3].commit, None,
            "nothing ran for it, and unknown is said rather than smoothed over"
        );

        // The report beside it is unchanged by sharing one walk.
        assert_eq!(t.overlap.unread, ["wsp-4"]);
        assert_eq!(
            t.overlap.shared,
            vec![("shared.txt".to_string(), vec!["wsp-1".to_string(), "wsp-2".to_string()])]
        );
    }

    /// The sweep has already taken the tree and the branch by the time anybody
    /// judges the run, so the record has to be readable from exactly that
    /// state — which is the whole reason it is written when it is.
    #[test]
    fn a_member_whose_branch_the_sweep_deleted_is_still_in_the_record() {
        let (_env, store, repo) = scratch("record-swept");
        task(&store, "wsp-1", "review");
        committed(&repo, "wsp-1");
        land(&repo, "wsp-1");
        let tip = git_out(&repo, &["rev-parse", "master"]);
        git_run(
            &repo,
            &["worktree", "remove", "--force", &repo.join(cmd_checkout::WORKTREES).join("wsp-1").display().to_string()],
        );
        git_run(&repo, &["branch", "-d", "wsp-1"]);

        let t = touched(&store, &["wsp-1".into()]);
        assert_eq!(t.landed[0].commit.as_deref(), Some(tip.as_str()), "the reflog outlives both");
        assert_eq!(t.landed[0].files, ["wsp-1.txt"]);
    }

    /// The same root, in the report rather than in the predicate. A branch that
    /// landed nothing is sitting on the trunk value it was cut from, so a
    /// search on the tip alone finds it in the reflog and hands it the diff of
    /// whatever really landed there — the trunk's own commit, reported as the
    /// work of members who had committed nothing at all.
    ///
    /// It is the same evidence and the same mistake as the barrier's, so it is
    /// fixed with it rather than separately: the entry has to *name* the branch.
    #[test]
    fn a_member_that_landed_nothing_is_not_handed_the_trunks_own_commit() {
        let (_env, store, repo) = scratch("empty-overlap");
        // Two entries in the trunk's reflog, so there is something below the
        // tip for the diff to reach for.
        std::fs::write(repo.join("theirs.txt"), "not ours\n").unwrap();
        git_run(&repo, &["add", "theirs.txt"]);
        git_run(&repo, &["commit", "--quiet", "-m", "theirs"]);

        for id in ["wsp-1", "wsp-2"] {
            task(&store, id, "review");
            spawned(&repo, id);
        }

        let o = touched(&store, &["wsp-1".into(), "wsp-2".into()]).overlap;
        assert!(o.shared.is_empty(), "neither of them touched a file, let alone the same one");
        assert_eq!(o.unread, ["wsp-1", "wsp-2"], "and not knowing is said, not smoothed over");
    }

    /// The state the report was written for, and the one it could not read: a
    /// member whose tree was taken away after it landed.
    ///
    /// `wsp despawn` ends an agent by removing its tree, and `remove` deletes
    /// the branch with `git branch -d`, which succeeds *because* the work is
    /// merged. So the ordinary close of a member's work is exactly the state
    /// where a branch lookup answers nothing — and the barrier reported the
    /// one member it could still see as sharing a file with nobody.
    ///
    /// The reflog is untouched by any of that, and since `worklist-013` the
    /// entry names the branch, so the name is the whole lookup.
    #[test]
    fn a_member_whose_tree_was_taken_away_after_it_landed_is_still_read() {
        let (_env, store, repo) = scratch("swept");
        std::fs::write(repo.join("shared.txt"), "1\n2\n3\n4\n5\n6\n7\n8\n9\n10\n").unwrap();
        git_run(&repo, &["add", "shared.txt"]);
        git_run(&repo, &["commit", "--quiet", "-m", "shared"]);

        for (id, line) in [("wsp-1", 0usize), ("wsp-2", 9)] {
            task(&store, id, "review");
            let dir = committed(&repo, id);
            let mut lines: Vec<String> =
                std::fs::read_to_string(dir.join("shared.txt")).unwrap().lines().map(String::from).collect();
            lines[line] = id.to_string();
            std::fs::write(dir.join("shared.txt"), lines.join("\n") + "\n").unwrap();
            git_run(&dir, &["commit", "--quiet", "--all", "--message", "shared"]);
            git_run(&dir, &["rebase", "--quiet", "master"]);
            land(&repo, id);
        }
        // What `despawn` leaves behind, in the order `remove` does it.
        let dir = repo.join(cmd_checkout::WORKTREES).join("wsp-1");
        git_run(&repo, &["worktree", "remove", "--force", &dir.display().to_string()]);
        git_run(&repo, &["branch", "-d", "wsp-1"]);

        let o = touched(&store, &["wsp-1".into(), "wsp-2".into()]).overlap;
        assert_eq!(
            o.shared,
            vec![("shared.txt".to_string(), vec!["wsp-1".to_string(), "wsp-2".to_string()])],
            "the branch is gone and the reflog still names what it landed"
        );
        assert!(o.unread.is_empty(), "and nothing about it is unreadable");
    }

    /// Land, review, land again is the ordinary shape of a member's work, and
    /// every land is a separate entry in the trunk's reflog. Reading one of
    /// them reports a fraction of what the member touched — and the fraction
    /// that is missing is where the overlap was, so a real collision prints as
    /// `none`, which is the clean bill of health this report exists to refuse.
    #[test]
    fn a_member_that_landed_twice_is_read_on_both_of_its_lands() {
        let (_env, store, repo) = scratch("twice");
        task(&store, "wsp-1", "review");
        task(&store, "wsp-2", "review");

        let first = committed(&repo, "wsp-1"); // wsp-1.txt
        std::fs::write(first.join("early.txt"), "mine\n").unwrap();
        git_run(&first, &["add", "."]);
        git_run(&first, &["commit", "--quiet", "-m", "early"]);
        land(&repo, "wsp-1");
        // The second land, with a file the companion never touches: the newest
        // entry alone says these two members share nothing.
        std::fs::write(first.join("late.txt"), "mine\n").unwrap();
        git_run(&first, &["add", "."]);
        git_run(&first, &["commit", "--quiet", "-m", "late"]);
        land(&repo, "wsp-1");

        let second = committed(&repo, "wsp-2");
        git_run(&second, &["rebase", "--quiet", "master"]);
        std::fs::write(second.join("early.txt"), "theirs\n").unwrap();
        git_run(&second, &["commit", "--quiet", "--all", "--message", "early too"]);
        land(&repo, "wsp-2");

        let o = touched(&store, &["wsp-1".into(), "wsp-2".into()]).overlap;
        assert_eq!(
            o.shared,
            vec![("early.txt".to_string(), vec!["wsp-1".to_string(), "wsp-2".to_string()])],
            "the file they shared is on wsp-1's first land, not its last"
        );
    }

    /// The same arity fault one level up, where the branch is asked for under
    /// every name the task has had. A member that lands, gets renumbered, and
    /// lands again from a fresh tree has one entry under each name, and taking
    /// the first name that answers drops the other land entirely.
    #[test]
    fn a_member_renumbered_between_two_lands_is_read_under_both_of_its_names() {
        let (_env, store, repo) = scratch("renamed");
        task(&store, "wsp-1", "review");
        task(&store, "wsp-2", "review");

        // The first land, under the id the tree was cut with.
        let old = committed(&repo, "wsp-9"); // wsp-9.txt
        std::fs::write(old.join("early.txt"), "mine\n").unwrap();
        git_run(&old, &["add", "."]);
        git_run(&old, &["commit", "--quiet", "-m", "early"]);
        land(&repo, "wsp-9");
        store.rename_tasks(&BTreeMap::from([("wsp-9".to_string(), "wsp-1".to_string())])).unwrap();

        // And a second, from a tree cut under the new one — which is what
        // `ensure` does for a task whose first tree is gone.
        let new = committed(&repo, "wsp-1"); // wsp-1.txt, off the trunk
        land(&repo, "wsp-1");

        let second = committed(&repo, "wsp-2");
        git_run(&second, &["rebase", "--quiet", "master"]);
        std::fs::write(second.join("early.txt"), "theirs\n").unwrap();
        git_run(&second, &["commit", "--quiet", "--all", "--message", "early too"]);
        land(&repo, "wsp-2");
        assert!(new.is_dir(), "both trees stood the whole time");

        let o = touched(&store, &["wsp-1".into(), "wsp-2".into()]).overlap;
        assert_eq!(
            o.shared,
            vec![("early.txt".to_string(), vec!["wsp-1".to_string(), "wsp-2".to_string()])],
            "the shared file is on the land the member made under its old id"
        );
    }

    /// The whole of what "derived" means, asserted as arithmetic — and the line
    /// between the two things that used to be one number.
    ///
    /// **Where the run is** moves when somebody passes a barrier. **What is
    /// holding the group in front of it** moves because the tasks moved. Both
    /// are computed every time and neither is written down, which is the
    /// `batch` handbook's failure made impossible rather than warned about.
    /// Running them together is `worklist-049`: the run walked on past a
    /// barrier nobody had read the moment its members went quiet.
    /// `wsp-769`: a repair tick in which no ref moved spawns one git call for a
    /// repository however many lists and members read it, and what it reads is
    /// what the uncached walk reads.
    #[test]
    fn a_tick_in_which_no_ref_moved_asks_git_once_per_repository() {
        let (_env, store, repo) = scratch("tick-reads");
        for id in ["wsp-1", "wsp-2", "wsp-3", "wsp-4"] {
            task(&store, id, "review");
        }
        committed(&repo, "wsp-1");
        spawned(&repo, "wsp-2");
        committed(&repo, "wsp-3");
        land(&repo, "wsp-3");
        let w = list("- 1  wsp-1  wsp-2  wsp-3  wsp-4\n");
        let shape = |p: &Position| format!("{:?}", p.members);

        let plain = shape(&position(&store, &w, Reading::Landed));
        assert!(plain.contains("Ahead"), "the fixture has a member ahead: {plain}");

        let reads = tick_reads();
        let first = shape(&position(&store, &w, Reading::Landed));
        drop(reads);
        assert_eq!(first, plain, "the tick's reads answer as git does");

        let _ = wsp_base::calls::drain_children();
        let reads = tick_reads();
        for _ in 0..3 {
            assert_eq!(shape(&position(&store, &w, Reading::Landed)), plain);
        }
        drop(reads);
        let git = wsp_base::calls::drain_children().0.get("git").map(|g| g.0).unwrap_or(0);
        assert_eq!(git, 1, "one git call for the repository, however many readers");

        // A ref that moved is read again.
        let reads = tick_reads();
        let _ = position(&store, &w, Reading::Landed);
        committed(&repo, "wsp-4");
        refs_moved();
        let moved = shape(&position(&store, &w, Reading::Landed));
        drop(reads);
        assert_ne!(moved, plain);
    }

    #[test]
    fn the_position_is_the_first_barrier_nobody_has_passed() {
        let (_env, store, _repo) = scratch("derived");
        for id in ["wsp-1", "wsp-2", "wsp-3"] {
            task(&store, id, "todo");
        }
        let mut w = list("- 1  wsp-1\n- 2  wsp-2  wsp-3\n");

        let p = position(&store, &w, Reading::Settled);
        assert_eq!(p.at, Some(1), "nothing is finished, so it is at the front");
        assert_eq!(p.of, 2);
        assert_eq!(p.members.len(), 1, "and it carries back the group being waited on");
        assert!(!p.at_barrier(), "what it is waiting on is the work");

        task(&store, "wsp-1", "review");
        let p = position(&store, &w, Reading::Settled);
        assert_eq!(p.at, Some(1), "the members finishing is not a barrier being crossed");
        assert!(p.at_barrier(), "and what it waits on now is the barrier, not the work");
        assert!(p.passed.is_empty(), "nothing is behind a barrier nobody has passed");

        passed(&mut w, 1, "the two of them agreed");
        let p = position(&store, &w, Reading::Settled);
        assert_eq!(p.at, Some(2), "somebody passed it, and that is what moves a run");
        assert!(!p.at_barrier());

        task(&store, "wsp-2", "done");
        let p = position(&store, &w, Reading::Settled);
        assert_eq!(p.at, Some(2), "one member of two is not the group");
        assert_eq!(p.holding().iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["wsp-3"]);

        task(&store, "wsp-3", "review");
        let p = position(&store, &w, Reading::Settled);
        assert!(p.at_barrier(), "the work is over");
        assert!(
            !p.finished(),
            "and a list whose last barrier nobody has read is not a list that has finished"
        );

        passed(&mut w, 2, "the record reads right");
        let p = position(&store, &w, Reading::Settled);
        assert!(p.finished(), "every barrier passed, and that is the whole of it");
        assert_eq!(p.at, None);
    }

    /// The other arm, and the one the fix nearly took away: **a plan has no
    /// barriers behind its groups**, so a draft's position is the first group
    /// not finished — which is where the run will begin.
    ///
    /// A list is routinely composed over work that is already done: design-only
    /// members reach `review` before anything is spawned, and the `batch` was
    /// written around 26 tasks in flight. Reading such a plan as standing at
    /// group 1 would tell somebody the wrong place, and `wsp worklist next`
    /// would name a group of finished members as what may start. It is `go`
    /// that turns those groups into barriers somebody passed, and from then on
    /// the walk is the barrier walk.
    #[test]
    fn a_plan_has_no_barriers_so_its_position_is_where_the_run_would_begin() {
        let (_env, store, _repo) = scratch("plan");
        for id in ["wsp-1", "wsp-2", "wsp-3"] {
            task(&store, id, "todo");
        }
        task(&store, "wsp-1", "review");
        let mut w = list("- 1  wsp-1\n- 2  wsp-2  wsp-3\n");
        w.set_status(crate::model::WorklistStatus::Draft);

        let p = position(&store, &w, Reading::Settled);
        assert_eq!(p.at, Some(2), "group 1 was finished before the list was written");
        assert_eq!(
            p.members.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(),
            ["wsp-2", "wsp-3"],
            "and the members carried back are the ones that would start"
        );

        // Started, with group 1 marked the way `go` marks it. From here the two
        // are the same walk, because there is now a verdict to walk over.
        w.set_status(crate::model::WorklistStatus::Running);
        passed(&mut w, 1, "already finished when the list started");
        assert_eq!(position(&store, &w, Reading::Settled).at, Some(2), "and it did not move");
    }

    /// The disagreement the design asks for, in one assertion: the same group,
    /// read two ways, at the same moment. `settled` says the work is done with
    /// and `landed` says the commit is still on a branch — which is exactly the
    /// "land it" read as "finish it" that cost the `batch` its most expensive
    /// hour, surfaced while somebody can still go and look.
    ///
    /// The two readings answer the same `at`, because a barrier nobody passed
    /// is a barrier nobody passed however the work reads. Where they part is
    /// [`Position::at_barrier`], which is the whole of what each reading is
    /// entitled to say.
    #[test]
    fn a_member_at_review_is_settled_and_the_barrier_still_will_not_open() {
        let (_env, store, repo) = scratch("disagree");
        task(&store, "wsp-1", "review");
        task(&store, "wsp-2", "todo");
        committed(&repo, "wsp-1");
        let w = list("- 1  wsp-1\n- 2  wsp-2\n");

        let free = position(&store, &w, Reading::Settled);
        assert_eq!(free.at, Some(1), "no verdict, so neither reading has gone anywhere");
        assert!(free.at_barrier(), "and the free reading has nothing left holding group 1");

        let p = position(&store, &w, Reading::Landed);
        assert_eq!(p.at, Some(1), "nor has the expensive one");
        assert!(!p.at_barrier(), "which says the work is not done, where the free one said it was");
        let held = p.holding();
        assert_eq!(held.len(), 1);
        assert_eq!(held[0].settlement, Settlement::Review, "both answers are on the one member");
        assert_eq!(held[0].note(), "1 commit not on master", "and the note says where the work is");

        land(&repo, "wsp-1");
        let p = position(&store, &w, Reading::Landed);
        assert!(p.at_barrier(), "landing it leaves the barrier and nothing else");
        assert_eq!(p.at, Some(1), "which is still a barrier, and still nobody has passed it");
    }

    /// `wsp-341`: a member reviewed ready is owed a verifier, and it is not
    /// landed — the barrier still waits for the verifier's land.
    #[test]
    fn a_ready_member_owes_a_verifier_and_holds_the_barrier() {
        let (_env, store, repo) = scratch("ready");
        task(&store, "wsp-1", "review");
        let dir = committed(&repo, "wsp-1");
        let w = list("- 1  wsp-1\n");

        let p = position(&store, &w, Reading::Landed);
        assert!(!p.members[0].ready && !p.members[0].owes_a_verifier(), "no ready line, no verifier yet");

        let tip = git_out(&dir, &["rev-parse", "HEAD"]);
        let mut t = store.find_task("wsp-1").unwrap();
        crate::log::note(&store, &mut t, &format!("{} {tip} on wsp-1", crate::repair::READY)).unwrap();
        let p = position(&store, &w, Reading::Landed);
        assert!(p.members[0].ready && p.members[0].owes_a_verifier());
        assert!(!p.members[0].finished(), "its work is not on the trunk");
        assert!(!p.at_barrier(), "so the barrier waits");
        assert!(crate::repair::landed(&store.find_task("wsp-1").unwrap()).is_none(), "and it never reads as landed");

        // A commit after the ready line: the ready record is stale.
        std::fs::write(dir.join("more.txt"), "more\n").unwrap();
        git_run(&dir, &["add", "."]);
        git_run(&dir, &["commit", "--quiet", "-m", "more"]);
        let p = position(&store, &w, Reading::Landed);
        assert!(!p.members[0].ready, "a ready line for an older commit is not the tip");

        // Landed: finished, not ready.
        land(&repo, "wsp-1");
        let p = position(&store, &w, Reading::Landed);
        assert!(p.members[0].finished() && !p.members[0].ready);
    }

    /// The state `ahead()` alone does not have. A group nobody has spawned for
    /// has no branches, and every one of its members would otherwise read as
    /// having nothing outstanding — the barrier opening on work that has not
    /// begun, which is the single failure it exists to prevent.
    #[test]
    fn a_member_that_has_never_run_does_not_read_as_landed() {
        let (_env, store, repo) = scratch("no-branch");
        task(&store, "wsp-1", "todo");
        let w = list("- 1  wsp-1\n");

        let p = position(&store, &w, Reading::Landed);
        assert_eq!(p.at, Some(1), "no branch and no work done is not finished");
        assert_eq!(p.members[0].landing, Some(Landing::NoBranch));
        assert_eq!(p.members[0].note(), "no branch — nothing has run for it, or it landed and was swept");

        // The other half of the ambiguity: a branch is deleted with `-d`, which
        // refuses unless the work is merged, so a missing branch on a settled
        // task is work that landed and was swept.
        committed(&repo, "wsp-1");
        land(&repo, "wsp-1");
        git_run(&repo, &["worktree", "remove", "--force", &repo.join(cmd_checkout::WORKTREES).join("wsp-1").display().to_string()]);
        git_run(&repo, &["branch", "-d", "wsp-1"]);

        // Still `todo`, which is the state `wsp despawn` leaves behind when an
        // agent lands and ends without marking its task — and the state the
        // note used to describe as work that had never run.
        let p = position(&store, &w, Reading::Landed);
        assert_eq!(p.members[0].landing, Some(Landing::NoBranch), "the same reading either way");
        assert!(
            p.members[0].note().contains("landed and was swept"),
            "an open task whose branch was swept must not be reported as never started"
        );

        task(&store, "wsp-1", "review");
        let p = position(&store, &w, Reading::Landed);
        assert!(p.at_barrier(), "a swept tree on a settled task is finished, not started");
    }

    /// The same state at the other end, and the one that was actually costing
    /// us barriers: the branch is *there* and holds nothing, because
    /// `wsp checkout` cuts it at the trunk tip. Every member of every group
    /// looks like this from the moment it is spawned until its first commit.
    #[test]
    fn a_branch_with_nothing_on_it_does_not_read_as_landed() {
        let (_env, store, repo) = scratch("empty-branch");
        task(&store, "wsp-1", "doing");
        spawned(&repo, "wsp-1");
        let w = list("- 1  wsp-1\n- 2  wsp-2\n");

        let p = position(&store, &w, Reading::Landed);
        assert_eq!(p.at, Some(1), "a tree handed out this minute has not finished the group");
        assert_eq!(p.members[0].landing, Some(Landing::Nothing), "git has nothing to say either way");
        assert_eq!(p.members[0].note(), "nothing committed on its branch — or landed and never marked");

        // And the constraint the fix had to satisfy. `worklist-008` produces
        // prose in the store and not one line of code, so its branch will never
        // hold a commit: a predicate that demanded one would stall every
        // design-only member for ever, which is the failure the naive repair
        // makes and this one must not.
        task(&store, "wsp-1", "review");
        assert!(
            position(&store, &w, Reading::Landed).at_barrier(),
            "design-only work is finished when the store says so, branch or no branch"
        );
    }

    /// The reproduction, at the size it was found at: a whole group spawned,
    /// nothing committed anywhere, and a barrier that used to say `finished`.
    ///
    /// `wsp-088` d4's named failure is a barrier opening early — it does not
    /// error, it starts the next group on a trunk missing this one's work — so
    /// this asserts the members are *named* as well as counted. An earlier
    /// reading dropped four of five spawned agents out of the group silently,
    /// and nothing in the one line a governor reads said they had ever been
    /// there.
    #[test]
    fn a_group_that_has_only_been_spawned_holds_the_barrier_and_names_who() {
        let (_env, store, repo) = scratch("spawned-group");
        for id in ["wsp-1", "wsp-2", "wsp-3"] {
            task(&store, id, "doing");
            spawned(&repo, id);
        }
        let w = list("- 1  wsp-1  wsp-2  wsp-3\n- 2  wsp-4\n");

        let p = position(&store, &w, Reading::Landed);
        assert_eq!(p.at, Some(1), "the barrier does not open on three trees and no commits");
        assert_eq!(
            p.holding().iter().map(|s| s.id.as_str()).collect::<Vec<_>>(),
            ["wsp-1", "wsp-2", "wsp-3"],
            "and every one of them is on the line that says what is holding it"
        );
        assert!(p.passed.is_empty(), "nothing behind it, so nothing to sweep");
    }

    /// One reading either side of the sweep, which is what settling `Nothing`
    /// against the store buys beyond the defect it closes.
    ///
    /// A member that landed and never reached `review` used to read *finished*
    /// while its branch stood and *never started* the moment the sweep deleted
    /// that branch — the barrier opening on evidence its own cleanup then
    /// destroyed. Both sides now say the same thing, and [`Position::slipped`]
    /// is left holding one case instead of two.
    #[test]
    fn a_landed_branch_reads_the_same_before_and_after_its_tree_is_swept() {
        let (_env, store, repo) = scratch("either-side");
        task(&store, "wsp-1", "doing");
        committed(&repo, "wsp-1");
        land(&repo, "wsp-1");
        let w = list("- 1  wsp-1\n");

        assert_eq!(position(&store, &w, Reading::Landed).at, Some(1), "landed, and the status never came");

        git_run(&repo, &["worktree", "remove", "--force", &repo.join(cmd_checkout::WORKTREES).join("wsp-1").display().to_string()]);
        git_run(&repo, &["branch", "-d", "wsp-1"]);
        assert_eq!(
            position(&store, &w, Reading::Landed).at,
            Some(1),
            "and the sweep taking the branch changes nothing about the answer"
        );
    }

    /// Absence is somebody's decision and it must not stall a night. The id is
    /// still named, because the one thing nothing here may do is quietly edit
    /// the membership — that is the stale-plan failure with nobody left to
    /// notice it.
    #[test]
    fn a_member_the_store_has_never_heard_of_is_settled_and_still_named() {
        let (_env, store, _repo) = scratch("dangling");
        task(&store, "wsp-1", "review");
        let w = list("- 1  wsp-1  wsp-gone\n- 2  wsp-also-gone\n");

        let p = position(&store, &w, Reading::Landed);
        assert!(p.at_barrier(), "a deleted task does not hold the barrier");
        assert_eq!(dangling(&store, &w), ["wsp-gone", "wsp-also-gone"], "and both are reported, ahead of the position");
        assert_eq!(
            member(&store, &mut Repos::new(&store), "wsp-gone", Reading::Landed).settlement,
            Settlement::Gone
        );
    }

    /// The point of referencing rather than owning, as a test: the `batch` moved
    /// 26 tasks into a project and back out again for want of this. A member
    /// that changes project is looked up fresh, so it lands in the repository it
    /// lives in now.
    #[test]
    fn a_member_moved_to_another_project_is_read_where_it_now_lives() {
        let (env, store, repo) = scratch("moved");
        let other = env.path("other");
        std::fs::create_dir_all(&other).unwrap();
        git_run(&other, &["init", "--quiet", "-b", "trunk"]);
        std::fs::write(other.join("kept.txt"), "one\n").unwrap();
        git_run(&other, &["add", "kept.txt"]);
        git_run(&other, &["commit", "--quiet", "-m", "first"]);
        let mut p = Project::new("backend");
        p.roots = vec![other.display().to_string()];
        store.save_project(&p).unwrap();

        task(&store, "wsp-1", "review");
        committed(&repo, "wsp-1");
        let w = list("- 1  wsp-1\n");
        assert_eq!(position(&store, &w, Reading::Landed).at, Some(1), "unlanded where it was");

        let mut t = store.task("wsp-1").unwrap();
        t.project = Some("backend".into());
        store.save_task(&t).unwrap();
        committed(&other, "wsp-1");

        let p = position(&store, &w, Reading::Landed);
        assert_eq!(p.at, Some(1), "and unlanded where it now is");
        assert_eq!(
            p.members[0].note(),
            "1 commit not on trunk",
            "the trunk branch is read from the repository, not assumed"
        );
        land(&other, "wsp-1");
        assert!(position(&store, &w, Reading::Landed).at_barrier());
    }

    /// wsp-112: `compound`'s shape, reproduced without `--cwd` or any per-task
    /// hint — a project with two roots, and work landed in the **second**.
    ///
    /// `root_of`'s bug was silent: it took the first root and searched only
    /// that repository's reflog, so `compound-12N`'s land in `~/claude/wsp`
    /// went unread against `~/claude/compound`'s history and every barrier on
    /// `backend-audit` reported the group unlanded and unreadable. This is the
    /// same shape with the order of `p.roots` chosen so the naive first-root
    /// read fails: were `landing` or `touched` still asking only `roots[0]`,
    /// `at_barrier` below would stay false and `commit` would stay `None`.
    #[test]
    fn a_project_with_two_roots_is_read_off_whichever_one_holds_the_work() {
        let (env, store, first) = scratch("tworoots");
        let second = env.path("second");
        std::fs::create_dir_all(&second).unwrap();
        git_run(&second, &["init", "--quiet", "-b", "trunk"]);
        std::fs::write(second.join("kept.txt"), "one\n").unwrap();
        git_run(&second, &["add", "kept.txt"]);
        git_run(&second, &["commit", "--quiet", "-m", "first"]);

        let mut p = store.project("wsp").unwrap();
        // `first` stays `roots[0]` — the root a naive read would stop at.
        p.roots.push(second.display().to_string());
        store.save_project(&p).unwrap();
        assert!(first.exists(), "the first root is real and untouched by this task's work");

        task(&store, "wsp-1", "review");
        committed(&second, "wsp-1");
        let w = list("- 1  wsp-1\n");
        assert_eq!(
            position(&store, &w, Reading::Landed).at,
            Some(1),
            "unlanded, and found — not `NoRepo` or `NoBranch` — in the second root"
        );

        land(&second, "wsp-1");
        assert!(
            position(&store, &w, Reading::Landed).at_barrier(),
            "landed in the project's second root, found with no flag and no per-task hint"
        );

        let t = touched(&store, &["wsp-1".to_string()]);
        assert!(t.overlap.unread.is_empty(), "the member's land was found, not reported as unread");
        assert!(
            t.landed[0].commit.is_some(),
            "commit read back off the second root's reflog, the account `backend-audit` could not get"
        );
    }

    /// A task renumbered mid-run keeps its work on a branch of the name it had
    /// then — the same fact `checkout_dir` resolves for the directory. Without
    /// this the member reads as never having run and the barrier stalls on work
    /// that is already on the trunk.
    #[test]
    fn work_on_the_branch_a_task_used_to_be_called_still_counts() {
        let (_env, store, repo) = scratch("renamed");
        task(&store, "wsp-9", "review");
        committed(&repo, "old-3");
        std::fs::write(store.ids_path(), r#"{"old-3":"wsp-9"}"#).unwrap();
        let w = list("- 1  wsp-9\n");

        let p = position(&store, &w, Reading::Landed);
        assert_eq!(p.at, Some(1), "the work is on the old branch and it is not on the trunk");
        assert_eq!(p.members[0].note(), "1 commit not on master");

        land(&repo, "old-3");
        assert!(
            position(&store, &w, Reading::Landed).at_barrier(),
            "and landing that branch finishes it"
        );
    }

    /// The store's half of the same fact, and it fails in the dangerous
    /// direction where git's fails in the safe one.
    ///
    /// A renumbering that reached everything except `worklists/` left the list
    /// naming a member by an id nothing answered to. The raw path read came
    /// back nothing, that read as `Gone`, and `Gone` is *settled* — so the
    /// member stopped holding the barrier and the run walked on past work still
    /// on its branch, while `go` wrote "no task answers to it" into the log
    /// where it reads later as evidence somebody archived it. The neighbouring
    /// test is the git half of this: there the same blindness merely *stalls* a
    /// barrier, which is why it was found first and this was not.
    ///
    /// The list here still names the old id on purpose. Every list written
    /// before the migration walk learned about `worklists/` is in exactly that
    /// state, and the store rewriting new ones does nothing for them.
    #[test]
    fn a_member_renumbered_out_from_under_a_list_still_holds_its_barrier() {
        let (_env, store, repo) = scratch("renumbered-member");
        task(&store, "wsp-9", "doing");
        committed(&repo, "wsp-9");
        std::fs::write(store.ids_path(), r#"{"old-3":"wsp-9"}"#).unwrap();
        let w = list("- 1  old-3\n");

        assert!(dangling(&store, &w).is_empty(), "a task answers to it perfectly well");

        let p = position(&store, &w, Reading::Landed);
        assert_eq!(p.at, Some(1), "the barrier is held by work that is still on its branch");
        assert_eq!(p.members[0].settlement, Settlement::Open(Status::Doing), "not gone: doing");
        assert_eq!(p.members[0].note(), "1 commit not on master");
        assert_eq!(
            p.members[0].id, "wsp-9",
            "named by the id it answers to now, not the one the list still uses — \
             that is the identity a tree is cut under and what `passed_by_running` \
             expands backwards from"
        );

        // `review` as well as the land, and that is not this test being made
        // to pass: a branch holding nothing is a branch that landed and one
        // `wsp checkout` cut at the trunk tip, and the store is what separates
        // them (`Landing::Nothing`). So the sequence here is the one an agent
        // actually performs, and the assertion still turns on the renumbering
        // — the id the list names is not the id either half is read under.
        land(&repo, "wsp-9");
        task(&store, "wsp-9", "review");
        assert!(
            position(&store, &w, Reading::Landed).at_barrier(),
            "and it opens on the landing, through the renumbering"
        );
    }

    /// Design-only work has no branch and never will, and there is nothing
    /// wrong with it — `wsp-095` sits in a group of phase one and produces
    /// prose. It finishes on the store, like anything else with nowhere to ask.
    #[test]
    fn a_member_with_no_repository_to_look_in_finishes_on_the_store() {
        let (_env, store, _repo) = scratch("no-repo");
        let mut t = Task::new("wsp-1", "wsp-1");
        t.status_raw = "todo".into();
        store.save_task(&t).unwrap(); // no project at all
        let w = list("- 1  wsp-1\n");

        let p = position(&store, &w, Reading::Landed);
        assert_eq!(p.members[0].landing, Some(Landing::NoRepo));
        assert_eq!(p.at, Some(1), "open work is not finished just because git cannot be asked");
        assert_eq!(p.members[0].note(), "no repository to look in");

        let mut t = store.task("wsp-1").unwrap();
        t.status_raw = "review".into();
        store.save_task(&t).unwrap();
        assert!(position(&store, &w, Reading::Landed).at_barrier());
    }

    /// The free reading is free: the panel redraws four times a second and a
    /// git process per member is not in that budget. Asserted as the absence of
    /// the expensive answer rather than as a stopwatch, which is the fact the
    /// budget actually rests on.
    #[test]
    fn the_settled_reading_never_asks_git() {
        let (_env, store, repo) = scratch("free");
        task(&store, "wsp-1", "review");
        committed(&repo, "wsp-1");
        let w = list("- 1  wsp-1\n");

        let p = position(&store, &w, Reading::Settled);
        assert!(p.at_barrier());
        assert_eq!(
            member(&store, &mut Repos::new(&store), "wsp-1", Reading::Settled).landing,
            None,
            "no branch question was asked"
        );
    }

    /// The sweep a barrier licenses, end to end, and the two halves of the
    /// predicate pulled apart. The group whose barrier is being crossed goes,
    /// and everything behind it goes; the group **ahead** of that barrier is
    /// not touched, however landed a member of it happens to be.
    ///
    /// The group being crossed is the one the position is standing **at**, not
    /// the one before it — `worklist-049`. That is the half of the fix that had
    /// to be made in the same change as the position itself: read the sweep off
    /// `passed` alone, as it was, and a barrier would now leave every tree it
    /// crosses standing.
    #[test]
    fn passing_a_barrier_sweeps_the_group_it_crosses_and_not_the_one_ahead() {
        let (_env, store, repo) = scratch("sweep");
        for id in ["wsp-1", "wsp-2", "wsp-3"] {
            task(&store, id, "review");
        }
        // Group 1 is done with and on the trunk. Group 2 has one member landed
        // and one still holding commits, so its own barrier stays shut.
        committed(&repo, "wsp-1");
        land(&repo, "wsp-1");
        committed(&repo, "wsp-2");
        land(&repo, "wsp-2");
        committed(&repo, "wsp-3");
        let mut w = list("- 1  wsp-1\n- 2  wsp-2  wsp-3\n");

        let p = position(&store, &w, Reading::Landed);
        assert_eq!(p.at, Some(1), "the run has not gone past a barrier nobody has read");
        assert!(p.at_barrier(), "and the work of the group it is standing at is over");
        assert!(p.passed.is_empty(), "nothing is behind it yet");

        let out = sweep(&store, &p, false).expect("the landed reading licenses it");
        assert_eq!(out.swept.removed, ["wsp-1"], "the group whose barrier is being crossed");
        assert!(out.earlier.is_empty(), "the group just crossed is not an earlier one");
        assert!(!repo.join(cmd_checkout::WORKTREES).join("wsp-1").exists(), "the passed tree is still here");
        assert!(
            repo.join(cmd_checkout::WORKTREES).join("wsp-2").join(".git").exists(),
            "a member of the group ahead of the barrier was swept"
        );

        // And with the verdict written, group 1 is behind the run rather than
        // under it, which is the state `passed` is for.
        passed(&mut w, 1, "clean");
        let p = position(&store, &w, Reading::Landed);
        assert_eq!(p.at, Some(2), "the verdict is what moved it");
        assert_eq!(p.passed.iter().map(|b| b.member.id.as_str()).collect::<Vec<_>>(), ["wsp-1"]);
        assert_eq!(p.passed[0].group, 1, "and it remembers which group it was in");
        assert!(!p.at_barrier(), "wsp-3 has not landed, so this barrier is not one to cross");
        assert!(
            sweep(&store, &p, false).expect("still licensed").swept.removed.is_empty(),
            "a group still being worked is not swept because the run is standing at it"
        );
    }

    /// What `--keep` actually buys, asserted rather than assumed, because it is
    /// the half of the sweep that is easy to believe wrongly. Keeping a group's
    /// trees at one barrier does not keep them: the next barrier takes them,
    /// since by then that group is one further behind and the licence is word
    /// for word the same. So the flag **defers**, and the only thing that makes
    /// that honest is `earlier` naming the trees a caller has to mention —
    /// somebody who kept a tree to go and look at it must not lose it in
    /// silence one group later.
    #[test]
    fn keeping_a_groups_trees_at_one_barrier_defers_them_to_the_next() {
        let (_env, store, repo) = scratch("keep");
        for id in ["wsp-1", "wsp-2", "wsp-3"] {
            task(&store, id, "review");
        }
        let mut w = list("- 1  wsp-1\n- 2  wsp-2\n- 3  wsp-3\n");
        let worktrees = repo.join(cmd_checkout::WORKTREES);
        // All three trees up front, because a member with no branch at all is a
        // member nothing has run for — worklist-002's own distinction — and the
        // barrier would settle on the store rather than on git.
        for id in ["wsp-1", "wsp-2", "wsp-3"] {
            committed(&repo, id);
        }

        // Barrier 1, passed with `--keep`, which is the caller writing the
        // verdict and not calling us at all — so nothing happens, which is
        // exactly what the flag promises, at this barrier.
        land(&repo, "wsp-1");
        let p = position(&store, &w, Reading::Landed);
        assert_eq!(p.at, Some(1), "group 1 has landed and nobody has read its barrier");
        assert!(p.at_barrier());
        passed(&mut w, 1, "kept, to go and look at it");
        assert!(worktrees.join("wsp-1").join(".git").exists(), "nobody swept anything");

        // Barrier 2, passed without it. Group 1's tree goes too, because by now
        // it is one more group behind and the licence for it is the same — and
        // it is named apart from group 2's, which is the sentence the caller
        // owes whoever kept it in order to go and look at it.
        //
        // `wsp land` rebases before it fast-forwards, and so does this: the
        // trunk moved when group 1 landed.
        git_run(&worktrees.join("wsp-2"), &["rebase", "--quiet", "master"]);
        land(&repo, "wsp-2");
        let p = position(&store, &w, Reading::Landed);
        assert_eq!(p.at, Some(2), "the verdict moved it on, and this is the barrier behind group 2");
        assert!(p.at_barrier());
        let out = sweep(&store, &p, false).expect("the landed reading licenses it");
        assert_eq!(out.swept.removed, ["wsp-1", "wsp-2"], "the deferred tree did not go with this one");
        assert_eq!(out.earlier, ["wsp-1"], "and the caller cannot say which one it kept last time");
        assert!(worktrees.join("wsp-3").join(".git").exists(), "the group ahead of the barrier was swept");
    }

    /// The one refusal that is about the *reading* rather than the tree, and it
    /// is the reason [`Position`] carries which question it answered. `Settled`
    /// says a task reached `review`, which arrives before the commit is on the
    /// trunk — the `batch`'s costliest failure — and a directory is not removed
    /// on that.
    #[test]
    fn a_tree_is_never_removed_on_the_free_reading() {
        let (_env, store, repo) = scratch("sweep-reading");
        task(&store, "wsp-1", "review");
        task(&store, "wsp-2", "todo");
        committed(&repo, "wsp-1");
        let w = list("- 1  wsp-1\n- 2  wsp-2\n");

        let p = position(&store, &w, Reading::Settled);
        assert_eq!(p.at, Some(1), "nobody has passed a barrier, on either reading");
        assert!(
            p.at_barrier(),
            "and on the free reading the group looks done, which is what makes this the dangerous one"
        );
        assert!(sweep(&store, &p, false).is_err(), "a tree was removed on a status");
        assert!(repo.join(cmd_checkout::WORKTREES).join("wsp-1").join(".git").exists());
    }

    /// The same licence in the shape a directory walk wants it, and the reason
    /// it is affordable: a store with nothing running answers without starting
    /// one git process, which is what lets `wsp checkout --sweep` and `doctor`
    /// ask the question at all.
    #[test]
    fn only_a_running_worklist_licenses_a_sweep_and_a_quiet_store_costs_nothing() {
        let (_env, store, repo) = scratch("licence");
        task(&store, "wsp-1", "review");
        committed(&repo, "wsp-1");
        land(&repo, "wsp-1");
        task(&store, "wsp-2", "todo");

        let mut w = list("- 1  wsp-1\n- 2  wsp-2\n");
        w.set_status(crate::model::WorklistStatus::Draft);
        store.save_worklist(&w).unwrap();
        assert!(passed_by_running(&store).is_empty(), "a draft plan licensed a removal");

        w.set_status(crate::model::WorklistStatus::Running);
        store.save_worklist(&w).unwrap();
        assert!(
            passed_by_running(&store).is_empty(),
            "group 1 has landed and nobody has read its barrier — that is not a licence, \
             and `wsp checkout --sweep` took both of its trees on it (worklist-049)"
        );

        passed(&mut w, 1, "clean");
        store.save_worklist(&w).unwrap();
        assert_eq!(passed_by_running(&store).into_iter().collect::<Vec<_>>(), ["wsp-1"]);

        // The id the task used to have is in it too: a tree made before the
        // renumbering is named after that one, and a directory walk sees the
        // name and nothing else.
        std::fs::write(store.ids_path(), r#"{"old-3":"wsp-1"}"#).unwrap();
        assert_eq!(
            passed_by_running(&store).into_iter().collect::<Vec<_>>(),
            ["old-3", "wsp-1"],
            "a tree left under an old id is invisible to the sweep that should take it"
        );
    }

    /// A worklist nobody has put a group in is not waiting on anything. The
    /// alternative — a position of 1 in a list of 0 — is a barrier with nothing
    /// behind it, and `next` would have to special-case it anyway.
    #[test]
    fn a_worklist_with_no_groups_is_finished_rather_than_stuck_at_the_front() {
        let (_env, store, _repo) = scratch("empty");
        let p = position(&store, &Worklist::new("batch", "Overnight batch"), Reading::Landed);
        assert!(p.finished());
        assert_eq!(p.of, 0);
    }

    /// Membership, read the way routing reads it: which list a task is in and
    /// which group of it — and **only while that list is running**.
    ///
    /// The status half is the load-bearing one. A draft list is a plan, and
    /// somebody planning tomorrow night into a second list must not move where
    /// tonight's raised hands are delivered; the run is what gives one list a
    /// claim on a task. `held` is the same rule read from the other end: a run
    /// somebody stopped has stopped answering for its members too.
    #[test]
    fn only_a_running_list_says_where_a_task_sits() {
        let (_env, store, _repo) = scratch("running");
        for id in ["wsp-1", "wsp-2", "wsp-3"] {
            task(&store, id, "todo");
        }
        let mut w = list("- 1  wsp-1\n- 2  wsp-2  wsp-3\n");

        // Drafted and not started: a plan, and no claim on anything in it.
        w.set_status(crate::model::WorklistStatus::Draft);
        store.save_worklist(&w).unwrap();
        assert_eq!(Running::read(&store).of("wsp-1"), None, "a draft list is not a run");

        w.set_status(crate::model::WorklistStatus::Running);
        store.save_worklist(&w).unwrap();
        let r = Running::read(&store);
        assert_eq!(
            r.of("wsp-2"),
            Some(&Placing { list: "batch".into(), group: 2, of: 2, run: false }),
            "the group it is a member of, not the group the run is at"
        );
        assert_eq!(r.list_of("wsp-1").as_deref(), Some("batch"));
        assert_eq!(r.of("wsp-9"), None, "a task nobody has listed");

        // Stopped. The members are still written down and the run is not
        // answering for them any more.
        w.set_status(crate::model::WorklistStatus::Held);
        store.save_worklist(&w).unwrap();
        assert_eq!(Running::read(&store).of("wsp-1"), None, "a held run has stopped answering");
    }

    /// **A row a list spawns is answered for by the list, member or not.**
    /// `wsp-165`: a barrier seat's `wsp ask` named `tooling`, the project's
    /// ancestor, because the barrier row is spawned by the worklist and carries
    /// no `list:` of its own — and a verifier hangs under the member it checks,
    /// which is the same gap one row down.
    #[test]
    fn a_barrier_and_a_verifier_answer_to_the_list_that_spawned_them() {
        let (_env, store, _repo) = scratch("list-for");
        task(&store, "wsp-1", "doing");
        task(&store, "wsp-9", "todo");
        let mut barrier = Task::new("Barrier: batch group 1", "wsp-2");
        barrier.tags = vec![crate::cycle::BARRIER_TAG.to_string()];
        let mut verifier = Task::new("Verify wsp-1", "wsp-3");
        verifier.tags = vec![crate::cycle::VERIFY_TAG.to_string()];
        verifier.parent = Some("wsp-1".into());
        let mut recheck = Task::new("Barrier: batch group 1 (recheck 2)", "wsp-4");
        recheck.tags = barrier.tags.clone();
        let mut elsewhere = Task::new("Barrier: other group 1", "wsp-5");
        elsewhere.tags = barrier.tags.clone();
        let mut untagged = Task::new("Barrier: batch group 1", "wsp-6");
        untagged.tags.clear();

        let mut w = list("- 1  wsp-1\n");
        store.save_worklist(&w).unwrap();
        let r = Running::read(&store);
        assert_eq!(r.list_for(&barrier), Some("batch"));
        assert_eq!(r.list_for(&recheck), Some("batch"), "a re-check is the same barrier");
        assert_eq!(r.list_for(&verifier), Some("batch"), "through the member it verifies");
        assert_eq!(r.list_for(&store.find_task("wsp-1").unwrap()), Some("batch"), "and a member is as before");
        assert_eq!(r.list_for(&elsewhere), None, "a barrier of a list that is not running");
        assert_eq!(r.list_for(&untagged), None, "a title alone is not a barrier");
        assert_eq!(r.list_for(&store.find_task("wsp-9").unwrap()), None, "and an unlisted task");

        w.set_status(crate::model::WorklistStatus::Held);
        store.save_worklist(&w).unwrap();
        let r = Running::read(&store);
        assert_eq!(r.list_for(&barrier), None, "a held run has stopped answering for its barrier too");
        assert_eq!(r.list_for(&verifier), None);
    }

    /// The ordinary state, which is the one that has to cost nothing: a store
    /// that has never made a worklist reads as an empty map rather than as an
    /// error, and every question of it is `None`.
    #[test]
    fn a_store_with_no_worklists_is_simply_nothing_running() {
        let (_env, store, _repo) = scratch("none");
        task(&store, "wsp-1", "todo");
        assert_eq!(Running::read(&store).of("wsp-1"), None);
        assert_eq!(running_position(&store, "batch"), None, "and no list is anywhere");
    }

    /// Where the *run* is, for a caller holding a slug — and only for a list
    /// that is running. A seat may be taken on a list before it starts, which
    /// is how somebody comes to be sitting there to start it, and a list that
    /// has not started is not anywhere yet.
    #[test]
    fn a_run_has_a_position_and_a_plan_does_not() {
        let (_env, store, _repo) = scratch("run-position");
        for id in ["wsp-1", "wsp-2"] {
            task(&store, id, "todo");
        }
        let mut w = list("- 1  wsp-1\n- 2  wsp-2\n");
        w.set_status(crate::model::WorklistStatus::Running);
        store.save_worklist(&w).unwrap();

        let at = running_position(&store, "batch").expect("it is running");
        assert_eq!((at.at, at.of), (Some(1), 2));
        assert!(!at.at_barrier());

        task(&store, "wsp-1", "review");
        let at = running_position(&store, "batch").unwrap();
        assert_eq!(at.at, Some(1), "the work moving does not take the run past a barrier");
        assert!(at.at_barrier(), "and what changed is what the group is waiting for");

        passed(&mut w, 1, "clean");
        store.save_worklist(&w).unwrap();
        assert_eq!(running_position(&store, "batch").unwrap().at, Some(2), "the verdict moves it");

        w.set_status(crate::model::WorklistStatus::Draft);
        store.save_worklist(&w).unwrap();
        assert_eq!(running_position(&store, "batch"), None, "a plan is not a run");
    }

    // ---- the list of lists ------------------------------------------------

    /// A worklist with a slug, a status and a log of its own, so a test can say
    /// what happened to the run as well as to its rows.
    fn named(store: &Store, id: &str, status: WorklistStatus, groups: &str) -> Worklist {
        let mut w = Worklist::new(id, id);
        w.body = format!("## Groups\n{groups}");
        w.set_status(status);
        store.save_worklist(&w).unwrap();
        w
    }

    /// A row that last moved at a stated instant, which is the half of activity
    /// the worklist's own log never sees.
    fn moved(store: &Store, id: &str, status: &str, when: &str) {
        let mut t = Task::new(id, id);
        t.project = Some("wsp".into());
        t.status_raw = status.into();
        t.updated = when.into();
        store.save_task(&t).unwrap();
    }

    /// A line in the worklist's own log, stamped when we say rather than now.
    /// `Worklist::log` writes the current instant, which is the one instant a
    /// test about ordering cannot use.
    fn logged(w: &mut Worklist, when: &str, what: &str) {
        w.body.push_str(&format!("\n## Log\n- {when} {what}\n"));
    }

    fn segment_of(store: &Store, w: &Worklist) -> Segment {
        listing(store, vec![w.clone()]).remove(0).segment
    }

    /// **The trap the whole axis exists to avoid.** `wsp worklist done` says
    /// there is nothing left to want from the *run*; it says nothing about
    /// whether anybody judged what came out of it. Measured on the store on
    /// 2026-08-20: five worklists `done`, all 47 of their members at `review`,
    /// none of them `done`-ed — so a list segmented on the status would have
    /// hidden every row this surface exists to show and drawn an empty list.
    ///
    /// The assertion is deliberately in both halves: the status *is* `done`,
    /// and the segment is not.
    #[test]
    fn a_finished_run_whose_rows_nobody_judged_is_unjudged_rather_than_closed() {
        let (_env, store, _repo) = scratch("unjudged");
        for id in ["wsp-1", "wsp-2"] {
            task(&store, id, "review");
        }
        let mut w = named(&store, "phase", WorklistStatus::Done, "- 1  wsp-1\n- 2  wsp-2\n");
        passed(&mut w, 1, "clean");
        passed(&mut w, 2, "clean");
        store.save_worklist(&w).unwrap();

        assert_eq!(w.status(), WorklistStatus::Done, "the run is over, and says so");
        assert_eq!(segment_of(&store, &w), Segment::Unjudged, "and the rows are still Ed's");
        assert_eq!(listing(&store, vec![w]).remove(0).open, 2, "both of them");
    }

    /// The other end of the same predicate, one row at a time, because the
    /// three conditions are an `and` and a surface that hid a list on any one
    /// of them would hide work.
    #[test]
    fn a_run_is_closed_only_when_every_row_is_done_and_every_barrier_answered() {
        let (_env, store, _repo) = scratch("closed");
        task(&store, "wsp-1", "done");
        task(&store, "wsp-2", "review");
        let mut w = named(&store, "phase", WorklistStatus::Done, "- 1  wsp-1\n- 2  wsp-2\n");
        passed(&mut w, 1, "clean");
        passed(&mut w, 2, "clean");
        store.save_worklist(&w).unwrap();
        assert_eq!(segment_of(&store, &w), Segment::Unjudged, "one row still at review");

        task(&store, "wsp-2", "done");
        assert_eq!(segment_of(&store, &w), Segment::Closed, "and now nothing is anybody's");

        let mut open = w.clone();
        let mut groups = open.groups();
        groups[0].verdict = String::new();
        open.set_groups(&groups);
        store.save_worklist(&open).unwrap();
        assert_eq!(
            segment_of(&store, &open),
            Segment::Unjudged,
            "a barrier nobody wrote at is as unfinished as a row nobody judged",
        );
    }

    /// A list `done` short of its last barrier was closed by a person, so the
    /// shut barrier does not keep it unjudged: its rows decide, and a running
    /// list is untouched.
    #[test]
    fn a_done_list_short_of_a_barrier_is_unjudged_while_a_row_is_at_review_and_closed_after() {
        let (_env, store, _repo) = scratch("short");
        task(&store, "wsp-1", "done");
        task(&store, "wsp-2", "review");
        let mut w = named(&store, "phase", WorklistStatus::Done, "- 1  wsp-1
- 2  wsp-2
");
        passed(&mut w, 1, "clean");
        store.save_worklist(&w).unwrap();
        assert!(!position(&store, &w, Reading::Settled).finished(), "group 2's barrier is shut");
        assert_eq!(segment_of(&store, &w), Segment::Unjudged, "a row is at review");

        task(&store, "wsp-2", "done");
        assert_eq!(segment_of(&store, &w), Segment::Closed, "every row done, barrier never passed");

        let mut running = w.clone();
        running.set_status(WorklistStatus::Running);
        store.save_worklist(&running).unwrap();
        assert_eq!(segment_of(&store, &running), Segment::Running, "a running list is unaffected");
    }

    /// The `gone` line is the last chance to put something back, and a list
    /// collapsed behind `⋯ N closed` is where that chance is lost. So a member
    /// the store has never heard of keeps the list out of `Closed` — and is
    /// not counted as an open row either, because there is no row left to act
    /// on and the count is of things somebody can do something to.
    #[test]
    fn a_member_that_has_gone_keeps_a_run_out_of_closed_without_being_counted() {
        let (_env, store, _repo) = scratch("gone");
        task(&store, "wsp-1", "done");
        let mut w = named(&store, "phase", WorklistStatus::Done, "- 1  wsp-1  wsp-2\n");
        passed(&mut w, 1, "clean");
        store.save_worklist(&w).unwrap();

        let read = listing(&store, vec![w]).remove(0);
        assert_eq!(read.segment, Segment::Unjudged);
        assert_eq!(read.gone, ["wsp-2"], "named, so a caller can print which one");
        assert_eq!(read.open, 0, "and not counted among the rows somebody can judge");
    }

    /// `phase-two` group 2, live in the store: three members, one of them from
    /// another project, no stop condition, no verdict and no log line recording
    /// it being passed. **`at` cannot see it** — the floor is the group after
    /// the *last* one carrying a verdict, so a hole below that is stepped
    /// straight over and the list drew the same `✓` as a run somebody read
    /// every barrier of — but the answer that carries `at` now carries the
    /// receipt too, filled on the walk that stepped over it.
    ///
    /// Monotonicity is not touched: `at` still says the run is finished, which
    /// is the answer that stops `next` offering to spawn work that landed
    /// yesterday. What is added is the report.
    #[test]
    fn a_barrier_the_run_walked_past_in_silence_is_named_on_the_answer_that_stepped_over_it() {
        let (_env, store, _repo) = scratch("silent");
        for id in ["wsp-1", "wsp-2", "wsp-3"] {
            task(&store, id, "done");
        }
        let mut w = named(&store, "phase", WorklistStatus::Done, "- 1  wsp-1\n- 2  wsp-2\n- 3  wsp-3\n");
        passed(&mut w, 1, "clean");
        passed(&mut w, 3, "clean");
        store.save_worklist(&w).unwrap();

        assert!(position(&store, &w, Reading::Settled).unwritten.eq(&[2]), "the walk names it");
        let read = listing(&store, vec![w]).remove(0);
        assert!(read.at.finished(), "the walk still says the run is over");
        assert_eq!(read.at.unwritten, [2], "and this is the group nobody wrote at");
        assert_eq!(
            read.segment,
            Segment::Unjudged,
            "so the run is not closed, however done its rows are",
        );
    }

    /// The line the collection must not cross: **the barrier the run is
    /// standing at is an open question, and a barrier it went past carrying
    /// nothing is a skipped one.** The stop fires before anything is
    /// collected, so only groups behind the last verdict are ever named —
    /// and a verdict written late closes the silence, because the field reads
    /// off the record rather than off an event that happened once.
    #[test]
    fn the_walk_names_the_barriers_it_went_past_and_not_the_one_it_stands_at() {
        let (_env, store, _repo) = scratch("unwritten");
        for id in ["wsp-1", "wsp-2", "wsp-3"] {
            task(&store, id, "done");
        }
        let mut w = list("- 1  wsp-1\n- 2  wsp-2\n- 3  wsp-3\n");

        // Nobody has answered anywhere: the run stands at the front, and there
        // is nothing behind it to have been silent about.
        let p = position(&store, &w, Reading::Settled);
        assert_eq!(p.at, Some(1));
        assert!(p.unwritten.is_empty());

        // Group 1 answered, group 2 not: the run stands at group 2's barrier.
        // It has not been passed, so its silence is the ordinary kind.
        passed(&mut w, 1, "clean");
        let p = position(&store, &w, Reading::Settled);
        assert_eq!(p.at, Some(2));
        assert!(p.unwritten.is_empty(), "the barrier in front of the run is not one it walked past");

        // `phase-two`'s shape: group 3 answered over group 2's silence. The
        // floor steps over the hole, and the walk names what it stepped over.
        passed(&mut w, 3, "clean");
        let p = position(&store, &w, Reading::Settled);
        assert!(p.finished());
        assert_eq!(p.unwritten, [2]);

        // Written late, the way phase four's G2 verdict was: the silence
        // closes, because this is a reading and not a memory.
        passed(&mut w, 2, "late, but written");
        assert!(position(&store, &w, Reading::Settled).unwritten.is_empty());
    }

    /// A plan has crossed no barriers at all, whatever its members read as. The
    /// guard is not hypothetical: a worklist composed out of the backlog
    /// legitimately holds work already at `review` — design-only rows reach it
    /// before anything is spawned — and without it every group in front of the
    /// first unfinished one would be reported as a barrier nobody wrote at.
    #[test]
    fn a_plan_has_crossed_no_barriers_however_its_rows_read() {
        let (_env, store, _repo) = scratch("plan");
        task(&store, "wsp-1", "review");
        task(&store, "wsp-2", "todo");
        let w = named(&store, "phase", WorklistStatus::Draft, "- 1  wsp-1\n- 2  wsp-2\n");

        let read = listing(&store, vec![w]).remove(0);
        assert_eq!(read.at.at, Some(2), "the plan is where the run would begin");
        assert!(read.at.unwritten.is_empty(), "and nothing behind it was passed in silence");
        assert_eq!(read.segment, Segment::Running, "a plan is the run's own segment");
    }

    /// Slug ordering carried no information at all — it put `phase-five` above
    /// `phase-four` above `phase-one` above `phase-six` — so the order is by
    /// last activity, newest first, under a segment order that puts what is in
    /// motion first and what is finished with last.
    ///
    /// The slugs here sort the opposite way on purpose: an assertion that
    /// passes under both orderings would prove nothing.
    #[test]
    fn the_list_orders_by_segment_and_then_by_what_happened_last() {
        let (_env, store, _repo) = scratch("order");
        for (id, when) in [("wsp-1", "2026-08-01T00:00:00Z"), ("wsp-2", "2026-08-02T00:00:00Z")] {
            moved(&store, id, "done", when);
        }
        let mut old = named(&store, "aaa-old", WorklistStatus::Done, "- 1  wsp-1\n");
        passed(&mut old, 1, "clean");
        logged(&mut old, "2026-08-01T12:00:00Z", "done — every barrier passed");
        store.save_worklist(&old).unwrap();

        let mut new = named(&store, "zzz-new", WorklistStatus::Done, "- 1  wsp-2\n");
        passed(&mut new, 1, "clean");
        store.save_worklist(&new).unwrap();

        let running = named(&store, "mmm-run", WorklistStatus::Running, "- 1  wsp-1\n");

        let order: Vec<String> =
            listing(&store, vec![old, new, running]).into_iter().map(|l| l.list.id).collect();
        assert_eq!(
            order,
            ["mmm-run", "zzz-new", "aaa-old"],
            "the run in motion first, then the newest thing to have happened",
        );
    }

    /// **The half of activity the worklist's own log never sees.** Nothing
    /// writes to a worklist's log when a row moves — the log holds what
    /// happened to the *run*: composed, started, each barrier passed, done —
    /// so a list ordered on it alone would be ordered by when its run ended and
    /// would not move when Ed spent an evening judging its rows. That is the
    /// activity this list exists to follow.
    #[test]
    fn a_row_moving_is_activity_on_the_run_and_the_log_never_hears_of_it() {
        let (_env, store, _repo) = scratch("clock");
        moved(&store, "wsp-1", "review", "2026-08-21T09:00:00Z");
        let mut w = named(&store, "phase", WorklistStatus::Done, "- 1  wsp-1\n");
        passed(&mut w, 1, "clean");
        logged(&mut w, "2026-08-19T10:00:00Z", "done — every barrier passed");
        store.save_worklist(&w).unwrap();

        let read = listing(&store, vec![w]).remove(0);
        assert_eq!(
            read.activity,
            util::epoch_of("2026-08-21T09:00:00Z"),
            "the row moved two days after the run wrote its last line",
        );
    }
}

/// [`seat_above`], reading what it needs: the governors, the projects, and the
/// scope's home if it is a list.
pub fn seat_above_in(store: &Store, scope: &str) -> Option<crate::governors::Seat> {
    let governors = store.governors();
    if governors.is_empty() {
        return None;
    }
    let home = home_of_scope(store, scope);
    crate::governors::seat_above(&governors, &crate::resolve::Index::new(store.projects()), scope, home.as_deref())
}
