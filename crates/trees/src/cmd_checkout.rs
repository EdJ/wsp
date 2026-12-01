//! `wsp checkout` — a working tree of this agent's own, and `wsp land` to put
//! it back on the trunk.
//!
//! The other half of the isolation `wsp verify` started. `verify` gives every
//! agent its own tree to *build* in, which was the half that bit hardest; this
//! is the half with no cheaper version, because the failure it answers is not a
//! build at all. Six times on 2026-08-15 and three more on 2026-08-17, one
//! agent's uncommitted work landed in another agent's commit, or was reverted
//! out from under it. None of the nine was carelessness and each got past the
//! defence built after the last one, because they all assumed something untrue:
//! that a checkout belongs to whoever is looking at it.
//!
//! Everything short of a tree each has been tried and is recorded on
//! robustness-010. Naming explicit paths does not help when the file is genuinely
//! being changed by both of you. Hunk-level staging only works if you are the
//! one committing. Announcing first does not help — a sweep happened twenty
//! minutes after the announcement, because the other agent committed *to give a
//! clean base* and took the edit with it. A private `GIT_INDEX_FILE` fixes the
//! index and leaves the tree. The common factor is that a working tree is
//! shared mutable state with no owner, and git stages by file.
//!
//! # One tree per task, not per agent
//!
//! [`crate::cmd_verify`] keys its build tree on the workspace, because a build
//! tree only has to be *somebody's* and an agent is a workspace rather than any
//! one of its panes. An edit tree is a different thing keyed on a different
//! fact: what
//! lands is a task's work, the branch is named for the task, and `spawn` knows
//! the task before the workspace it is about to open exists. An agent holds one
//! task at a time, so per-task is per-agent in practice — and when the agent
//! moves task it moves tree, which is right for a branch that is about to land.
//!
//! No task, no tree. A bare shell and the coordination seat stay in the trunk,
//! which is the tree a whole-tree review reads.
//!
//! # Short-lived branches, because review stays whole-tree
//!
//! Ed's call, 2026-08-17: we are not building per-agent review, because review
//! time goes up sharply once a reviewer has to visit each agent's corner. That
//! settles the branch question rather than leaving it open. If the reviewer
//! reads the trunk, then a long-lived per-task branch leaves them reading a tree
//! none of the work is in — so the branch has to be short and land early rather
//! than isolate for long.
//!
//! Git will not put two worktrees on one branch, so "they all share master" was
//! never available; the real choice was short-lived branches against
//! detached-HEAD plumbing, and the first is ordinary where the second is clever.
//!
//! [`land`] rebases onto the trunk and fast-forwards the trunk onto it. The
//! rebase is where two agents editing one file finally meet, and it is the point
//! of the whole arrangement: the collision that used to be a silent sweep is now
//! a conflict with both sides named, in your own tree, yours to resolve.
//!
//! # Landing leaves the tree standing
//!
//! `land` used to remove the tree it had landed, which read as tidiness and was
//! not. Ed's call, 2026-08-17: a task can be reopened, and a tree destroyed on
//! every land has to be rebuilt every time work resumes — a second checkout, a
//! cold `target/` and the minutes of both, paid on the routine act to save them
//! on the rare one.
//!
//! So the tree outlives the landing, and three things follow. Landing is
//! exactly what its name says — put my commits on the trunk — which makes it
//! safe to run repeatedly and safe to run from inside the tree: the first `land`
//! ever run deleted its own caller's cwd out from under it (robustness-047), and
//! that failure is now unreachable rather than handled. Removing is `checkout
//! --rm`, run when a task is genuinely finished, which is a moment somebody
//! decides rather than a side effect of a verb they run all day. And because a
//! command somebody has to remember is a command that gets forgotten — which is
//! the lesson of every leak recorded on robustness-010 — there is [`sweep`], the
//! same shape as `wsp archive` for tasks and `wsp reconcile --reap` for claims,
//! and it exists for the same reason both of those do.
//!
//! [`stale`] names three kinds of finished-with tree and [`sweep`] acts on two
//! of them, and which two is the whole of the judgement. A tree whose *task is
//! closed* goes, because somebody decided the work was over. A tree that is
//! merely clean and level with the trunk — [`Why::Idle`] — is reported forever
//! and never swept: it is indistinguishable from the tree made thirty seconds
//! ago for an agent who has not typed yet.
//!
//! # And the leak the leak leaves
//!
//! Everything above is about *directories*, because [`stale`] reads
//! `.worktrees`. Taking a tree away does not always take its branch — [`remove`]
//! keeps one git refuses to delete, which is what makes the removal recoverable
//! — so these verbs have been creating litter of their own that no reader wsp
//! has could see. Seven refs in `~/claude/wsp` on 2026-08-20, against eight live
//! trees.
//!
//! [`strays`] is that half, and it splits the same way. A branch whose commits
//! are all on the trunk is a name and nothing else, and [`sweep`] takes it with
//! `git branch -d` — git's own refusal is the guard, the same one [`remove`]
//! leans on. A branch still holding commits is **work**, and the only thing
//! wrong with it was that nothing said so: the sweep that made it named it once
//! on stdout and nothing has mentioned it since. Now `doctor` does, which is
//! the difference between a fact and a fact somebody reads.
//!
//! # The third reason, and it is evidence rather than a relaxed rule
//!
//! Eighteen worktrees and nineteen orphaned workspaces accumulated in a single
//! night, because everything an agent works on here sits at `review` by design
//! — `done` is Ed's — so the sweep's one reason never arrives and every one of
//! those trees reads as `Idle`. The refusal above is still right; what was
//! missing was a fact.
//!
//! A **worklist** has it. A member of a group a worklist has declared finished
//! is not a tree nobody has typed in: something put an agent on it, and its
//! work is on the trunk. So [`Why::Landed`] is `Idle` **plus that evidence** —
//! a strict subset of it, narrower and not broader — and it is the third thing
//! [`sweep`] acts on. The evidence arrives as a closure, the way `closed` does,
//! because it is not git's to answer: [`crate::worklist::passed_by_running`]
//! for a directory walk, and [`crate::worklist::sweep`] at a barrier, where it
//! is the same fact that opened the barrier and so costs nothing twice.
//!
//! That is the only place in this arrangement where directories are destroyed
//! on a predicate rather than on somebody's decision, so the refusals are the
//! point: uncommitted work stops it, and a member still holding its claim is
//! named with the `despawn` to run rather than swept out from under an agent
//! that is still in the room.
//!
//! # Looked for where the work lives, not only where you are standing
//!
//! Both verbs used to compute exactly one path — the repository the caller's
//! cwd is in, and the task id under its `.worktrees` — and answer for that path
//! alone. Right for an agent, which is standing in the tree it is asking about.
//! Wrong for everybody else, and in particular for a governor, which sits in
//! its project's seat and cleans up after tasks in lanes rooted in other
//! repositories. Run from the `wsp` seat, `wsp checkout fork-009 --rm` looked
//! under `~/claude/wsp`, found nothing, printed `no tree for fork-009` and
//! exited 0 — while the tree stood in `~/claude/backend/.worktrees/fork-009`.
//! Two survived that way on 2026-08-18 and were found by a `git worktree list`
//! run for an unrelated reason; both happened to be clean.
//!
//! So the search takes two candidates in order: the repository the caller is
//! standing in, and the repository the store says the task's project is worked
//! in — [`crate::resolve::Index::root_of`], which is the same answer
//! [`crate::cmd_spawn`] hands [`tree_for`] when it makes the tree. Where wsp
//! put it is now a place wsp looks.
//!
//! Only the *looking* widens. A tree is still made in the first candidate, so
//! `checkout` in a repository puts the tree in that repository, because a task
//! can genuinely be worked in two at once — `fork-006` had one tree in backend for
//! its UI and one in wsp for the panel, on the day this was written — and where
//! you are standing is the only statement of which you meant.
//!
//! When neither candidate has a tree, the answer names both. `no tree for X` on
//! its own is indistinguishable from "there was nothing to do", which is the
//! whole of why nobody looked again.
//!
//! # Under the root, gitignored
//!
//! The third question robustness-010 carried. [`crate::resolve::Index::project_for_cwd`]
//! and `overlap`'s `root_for` are longest-prefix matches against declared
//! project roots, so a worktree outside the root resolves to no project at all:
//! `wsp where` goes blank, the panel cannot place the pane, and `overlap` reads
//! two agents in two worktrees of one repository as `Elsewhere` — silencing the
//! warning in exactly the arrangement this creates. Nesting under the root makes
//! all of that work without touching resolution. Teaching resolution about
//! worktrees instead means asking git where a path belongs once per pane, in
//! `wsp brief`, which a session-start hook runs.
//!
//! What nesting costs is one line of `.gitignore` and one correction in
//! `overlap`, which would otherwise read a worktree under the trunk as *inside*
//! it and warn about an agent that can no longer reach your files. That is the
//! inverse of the failure above and just as expensive: a warning that is wrong
//! in the reassuring direction gets ignored, and one that is wrong in the
//! alarming direction gets ignored too.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use serde_json::json;

use crate::cmd_verify::{git, git_ok, toplevel};
use crate::place::Place;
use crate::store::Store;
use crate::util;
use crate::base::args::Args;

pub use crate::base::git::{trunk, trunk_branch, trunk_tip, WORKTREES};


/// What a land is and what follows it, said to the agent whose row it is.
/// `wsp-306`.
///
/// **Facts, not authority.** Six of 1,035 `wsp land` calls in three weeks were
/// refused by Claude Code's auto-mode classifier, read as a merge without
/// review or a change nobody asked for. A sentence claiming the person's
/// permission was tried first and refused in its turn: anything wsp prints is
/// agent-written, so it cannot carry the person's word, and only their own
/// settings or their own typing can. What wsp can say truly is whose act the
/// land is, what it does, what review follows, and what to do when a land is
/// refused — never a hand-rolled rebase and fast-forward (`robustness-071`).
pub const LANDING: &str = "A row ends with its own agent's `wsp land`, which rebases the row's \
     branch and fast-forwards the trunk; review follows it: wsp starts a read-only verifier on the land, and \
     the person reads the row before `wsp done`. A land that is refused is asked about with `wsp ask`, never \
     done by hand.";

/// What a member of a group wsp runs is told instead of [`LANDING`]: it does not
/// land. `wsp submit` is its whole last step, and the verifier that reads its
/// tree lands it on a hold.
pub const READY_FLOW: &str = "A row in a run wsp runs ends with `wsp submit`, which records the commit it is \
     ready at and does not land: a verifier reads your tree, and its `wsp verified --holds` lands the row \
     (rebased on the trunk, checks rerun where the trunk moved). A block sends the row back with nothing on the \
     trunk. Never `wsp land` it yourself, and never land by hand.";

/// What a by-merge row's member is told instead of [`LANDING`] or
/// [`READY_FLOW`] (`wsp-1019`): neither verb puts it on the trunk.
pub const BY_MERGE_FLOW: &str = "This row lands when its PR is merged: before you `wsp submit`, push your branch \
     and open its PR; after a send-back, push again before you submit again. Never merge it yourself, never \
     `wsp land` it, and never land by hand.";

/// The by-merge sentence of a member's work order (`wsp-1013`).
pub const BY_MERGE_ORDER: &str = "This row lands when its PR is merged: before you submit, push your branch \
     and open its PR; after a send-back, push again before you submit again. Never merge it yourself.";

/// The `tree` row of a by-merge row's leg short of the last, or of its piece
/// (`wsp-1023`): that seat does not submit the row, so it opens no PR.
pub const BY_MERGE_PART_TREE: &str = "your own, and it is the whole project — commit freely; the row lands when its PR is merged, and the seat that submits the row pushes the branch and opens it, not you, and `git show master:<path>` reads the trunk";

/// [`BY_MERGE_PART_TREE`] for a row that lands itself (`wsp-1116`).
pub const OWN_PART_TREE: &str = "your own, and it is the whole project — commit freely; the seat that submits the row lands it, not you, and `git show master:<path>` reads the trunk";

/// [`BY_MERGE_PART_TREE`] for a row in a run, which a verifier lands (`wsp-1116`).
pub const VERIFIED_PART_TREE: &str = "your own, and it is the whole project — commit freely; the seat that submits the row marks it ready and a verifier lands it, not you, and `git show master:<path>` reads the trunk";

/// Which way a row ends, the one fact every text about ending reads (`wsp-379`).
///
/// A member of a group wsp runs a verifier for (`Placing::run`) ends with
/// `wsp submit` and never lands: the verifier's `--holds` does. A row in no such
/// run lands itself, then reviews. A by-merge row, in a run or not, does
/// neither: its PR's merge lands it (`wsp-1019`). The banner, the packet's work order and the
/// sentences wsp says about a member that did not end properly all ask this,
/// so no two of them can tell the same row opposite things.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flow {
    /// A member of a verified run: `wsp submit` ends it, the verifier lands it.
    Verified,
    /// Any other row: its own `wsp land`, then `wsp submit`.
    Own,
    /// A by-merge row ([`crate::lands`]): its member pushes, opens the PR and
    /// ends with `wsp submit`; the merge lands it.
    ByMerge,
}

impl Flow {
    /// The flow of a row placed in a list, as `Placing::run` says.
    pub fn of(run: bool) -> Flow {
        if run { Flow::Verified } else { Flow::Own }
    }

    /// [`Flow::of`], unless the row lands by merge.
    pub fn landing(by_merge: bool, run: bool) -> Flow {
        if by_merge { Flow::ByMerge } else { Flow::of(run) }
    }

    /// The flow of a row by id, read from where it lands and the lists that
    /// are running.
    pub fn of_task(store: &Store, task: &str) -> Flow {
        Flow::landing(crate::lands::by_merge(store, task), (engine().runs)(store, task))
    }

    /// The `land` row of the banner.
    pub fn banner(self) -> &'static str {
        match self {
            Flow::Verified => READY_FLOW,
            Flow::Own => LANDING,
            Flow::ByMerge => BY_MERGE_FLOW,
        }
    }

    /// The `tree` row of the banner.
    pub fn tree(self) -> &'static str {
        match self {
            Flow::Verified => "your own, and it is the whole project — commit freely; `wsp submit` marks it ready and a verifier lands it, and `git show master:<path>` reads the trunk",
            Flow::Own => "your own, and it is the whole project — commit freely; `wsp land` puts it on the trunk, and `git show master:<path>` reads it",
            Flow::ByMerge => "your own, and it is the whole project — commit freely; the row lands when its PR is merged, so push your branch and open the PR, and `git show master:<path>` reads the trunk",
        }
    }

    /// [`Flow::tree`] for a seat that does only part of its row: a leg short of
    /// the last, or a piece.
    pub fn part_tree(self) -> &'static str {
        match self {
            Flow::Verified => VERIFIED_PART_TREE,
            Flow::Own => OWN_PART_TREE,
            Flow::ByMerge => BY_MERGE_PART_TREE,
        }
    }

    /// How a packet row's one-line order ends.
    pub fn order_end(self, task: &str) -> String {
        match self {
            Flow::Verified => format!(
                "Then commit and end with `wsp submit {task}`, its exit written to `$WSP_EXIT` as the packet's `Your exit` says: \
                 never `wsp land` it, the verifier that reads your tree lands it."
            ),
            Flow::Own => format!(
                "Then commit, run `wsp land {task}`, and end with `wsp submit {task}`, its exit written to `$WSP_EXIT` as \
                 the packet's `Your exit` says: the land alone leaves the row waiting."
            ),
            Flow::ByMerge => format!(
                "Then commit and end with `wsp submit {task}`, its exit written to `$WSP_EXIT` as the packet's `Your exit` says. \
                 {BY_MERGE_ORDER}"
            ),
        }
    }

    /// What a member reviewed with commits not on the trunk, and not ready, owes.
    pub fn owes(self, id: &str) -> String {
        match self {
            Flow::Verified => format!(
                "Its work is not recorded ready: it commits what is left in its tree and ends with `wsp submit {id}` \
                 again, and wsp starts the verifier on that. The verifier lands it, never the member."
            ),
            Flow::Own => format!(
                "Its land is its own agent's act, `wsp land {id}`, and wsp starts the verifier on the land."
            ),
            Flow::ByMerge => format!(
                "It lands when its PR is merged: its member pushes its branch, opens the PR and ends with `wsp submit {id}`."
            ),
        }
    }
}

/// The working tree a path is in, when it is one of ours.
///
/// A pure path rule on purpose: `overlap` calls it for every pane backend reports,
/// on every `wsp brief`, and asking git which worktree owns a path costs a
/// process each time. The layout is ours to define, so the answer is already in
/// the path — everything up to and including the component after `.worktrees`.
///
/// `None` means the trunk, or anywhere else at all. The caller wants the
/// distinction rather than a boolean: two paths are in the same working tree
/// only when this agrees about both, and "both in no worktree" is as much an
/// agreement as "both in that one".
pub fn worktree_of(p: &Path) -> Option<PathBuf> {
    let mut prefix = PathBuf::new();
    let mut parts = p.components();
    while let Some(c) = parts.next() {
        if c.as_os_str() == WORKTREES {
            let name = parts.next()?;
            prefix.push(c);
            prefix.push(name);
            return Some(prefix);
        }
        prefix.push(c);
    }
    None
}




/// Where a task's tree lives. The task id is the directory name and the branch
/// name both: it is already unique, and a worktree left behind names the task
/// that abandoned it.
pub fn checkout_dir(trunk: &Path, task: &str) -> PathBuf {
    let base = trunk.join(WORKTREES);
    let dir = base.join(task);
    if dir.join(".git").exists() {
        return dir;
    }
    // A tree made before the task was renumbered is named after the id it had
    // then, and its commits are on a branch of that name. Making a second tree
    // beside it would leave that work on a branch `land` no longer looks for —
    // which is why the migration deliberately does not rename trees somebody
    // may be standing in, and why the name is resolved here instead.
    for former in former_ids(task) {
        let old = base.join(&former);
        if old.join(".git").exists() {
            return old;
        }
    }
    dir
}

/// Ids this task used to have, newest first.
///
/// Read from the store rather than passed in, because every one of the twenty
/// callers of [`checkout_dir`] would otherwise have to carry a store it does
/// not need. It is one small file, read at most once per checkout, and a store
/// that has never renamed anything has no file at all.
fn former_ids(task: &str) -> Vec<String> {
    crate::store::Store::open()
        .renamed_ids()
        .into_iter()
        .filter(|(_, to)| to == task)
        .map(|(from, _)| from)
        .rev()
        .collect()
}

/// A branch left behind by a renumbering, still holding work.
///
/// Named and never taken. [`ensure`] cuts the tree it was asked for regardless;
/// this is the sentence that goes with it.
struct Orphan {
    /// A former id of the task, which is the branch its work is on.
    branch: String,
    /// How many commits it has that the trunk has not. Never zero — a branch
    /// with nothing outstanding is not worth a reader's attention, and saying
    /// so about every renumbered task would train them past the line that
    /// matters.
    commits: usize,
}

/// What making a tree found.
///
/// Two answers rather than one because the second is a *finding* and not a
/// result: the tree was made either way, and [`Orphan`] is what nobody was
/// looking at.
pub struct Made {
    /// Whether the tree was new.
    pub fresh: bool,
    orphan: Option<Orphan>,
}

/// The commits a former id's branch holds that the trunk has not, if there is
/// one and it holds any.
///
/// The looking half of `worklist-027`, and the whole of it: **adopting work is
/// asked for, never automatic** — the symmetric rule to `robustness-090` d1's
/// *destroying a record is asked for, never automatic*, and settled on this
/// task by two seats independently. A former id's branch may be work somebody
/// deliberately abandoned, and a task refiled because its first attempt was
/// wrong is a *common* reason to renumber, so reviving it under the new id
/// would put commits nobody chose to carry forward into a diff nobody expects.
/// A lost branch is discovered; a silently adopted one is discovered later.
///
/// So the answer is a sentence and never an action. [`checkout_dir`] resolves
/// a renumbered task's *directory* through the store and can be silent about
/// it because it cannot be wrong — there is one tree, it is where the work is,
/// and reusing it loses nothing. A branch is ambiguous in exactly the way a
/// directory is not, and nothing in the store records which kind it is.
///
/// Only paid for when a tree is being made, and only past the first line for a
/// task that has actually been renumbered: [`former_ids`] is empty for every
/// task in a store that has never renamed anything, and that store has no file
/// at all.
///
/// # The branch this names is a branch [`prune`] can delete
///
/// Said here because the two landed four hours apart and the next person to
/// touch either will not be looking at the other. `--sweep` now takes branches
/// with no tree, and a former id's branch is exactly that: the tree it was made
/// for was named after the old id and was swept, which is the whole case this
/// function exists for.
///
/// They do not collide, and not by luck — **both key on the same question**,
/// `ahead(trunk, branch)`. This reports only a branch holding commits the trunk
/// has not got, and `git branch -d` refuses to delete exactly that. So a branch
/// worth a sentence here cannot be taken there, and a former id's branch whose
/// every commit is on the trunk is dead in both readings: nothing to carry
/// forward, and nothing lost by removing the name.
///
/// The asymmetry to keep, if either side is ever widened: this **reports and
/// never adopts** — see the rule above — so the sentence it prints is the only
/// pointer wsp ever gives at that branch, and it prints only while a tree is
/// being made. [`strays`] is the other end of that: the same branch, found
/// again by anybody running `wsp doctor`, rather than once in output that has
/// scrolled away.
fn orphan(repo: &Path, onto: &str, task: &str) -> Option<Orphan> {
    former_ids(task).into_iter().find_map(|branch| {
        // Asked before it is compared, because `ahead()` on a branch that does
        // not exist answers the same empty list as one that has landed — the
        // conflation `worklist-002` named and `worklist-025` chased through
        // four call sites. Here it would silently drop the report.
        git(repo, &["rev-parse", "--verify", "--quiet", &format!("refs/heads/{branch}")])?;
        let commits = ahead(repo, onto, &branch).len();
        (commits > 0).then_some(Orphan { branch, commits })
    })
}

/// Make this task's tree if it has none.
///
/// The branch is created at the trunk's tip on first use and reused after, so
/// an agent that comes back to a task after a `wsp release` finds its own
/// commits rather than a fresh start.
///
/// A renumbered task whose tree was swept is the one case where that promise
/// fails, because the commits are on a branch of the id it had then and this
/// cuts a fresh one at the trunk tip. It still does — see [`orphan`] for why
/// adopting the old branch is the worse answer — but it no longer does it
/// silently, and the finding rides out on [`Made`] rather than being printed
/// from here, because two callers want it in two shapes.
pub fn ensure(repo: &Path, dir: &Path, task: &str, from: &str) -> Result<Made, String> {
    // Before the early return, because the guard is a property of the
    // repository rather than of this tree: a second agent arriving at a tree
    // that already exists is exactly who it is for. See `crate::guard` for why
    // it is installed here and not asked for by a verb.
    crate::guard::ensure(repo);
    if dir.join(".git").exists() {
        return Ok(Made { fresh: false, orphan: None });
    }
    // A directory left by a removed worktree, or a registration whose directory
    // is gone: both make `add` refuse, and both are what a cleanup step nobody
    // ran leaves behind.
    let _ = std::fs::remove_dir_all(dir);
    let _ = git(repo, &["worktree", "prune"]);
    std::fs::create_dir_all(dir.parent().unwrap_or(dir)).map_err(|e| e.to_string())?;

    let path = dir.display().to_string();
    let existing = git(repo, &["rev-parse", "--verify", "--quiet", &format!("refs/heads/{task}")]);
    if existing.is_some() {
        git_ok(repo, &["worktree", "add", "--quiet", &path, task])?;
    } else {
        git_ok(repo, &["worktree", "add", "--quiet", "-b", task, &path, from])?;
    }
    // Looked for on both arms, and not only where a fresh branch is cut. A
    // task renumbered after some of its work had already landed under the new
    // id has both branches, and the old one is no less invisible for that.
    Ok(Made { fresh: true, orphan: orphan(repo, from, task) })
}

/// How long the fetch before a cut may take before it is given up.
const FETCH_LIMIT: Duration = Duration::from_secs(20);

/// Brings the trunk level with the project's remote before `task`'s tree is cut
/// from it (compound-react-140 d1), so the row starts from what it will land on.
///
/// It never rewrites the trunk and never refuses the start: where the trunk is
/// not level afterwards (no remote, a fetch that fails, commits the remote
/// lacks) the tree is cut from the local trunk and the row's log says why.
/// Nothing is done where nothing is cut from the trunk (the tree or the branch
/// is there already), or for a name that is no row, such as a barrier check's.
///
/// Under the landing lock, so the trunk does not move under a land.
fn freshen(store: &Store, trunk: &Path, branch: &str, task: &str, dir: &Path) {
    if dir.join(".git").exists() || git(trunk, &["rev-parse", "--verify", "--quiet", &format!("refs/heads/{task}")]).is_some() {
        return;
    }
    let Some(t) = store.find_task(task) else { return };
    let remote = crate::model::project_of(&t)
        .and_then(|p| store.project(&p))
        .map_or_else(|| crate::model::DEFAULT_REMOTE.to_string(), |p| p.remote().to_string());
    let Some(why) = landing(store, || Ok(follow(trunk, &remote, branch))).unwrap_or_else(Some) else { return };
    let at = git(trunk, &["rev-parse", "--short", branch]).map(|s| s.trim().to_string()).unwrap_or_default();
    let line = format!("tree cut from local {branch} {at}: {}", why.split_whitespace().collect::<Vec<_>>().join(" "));
    eprintln!("wsp: {task}: {line}");
    // Read again: the fetch took time, and the row may have been written since.
    if let Some(mut t) = store.find_task(task) {
        t.log(&format!("wsp: {line}"));
        t.touch();
        if let Err(e) = store.save_task(&t) {
            eprintln!("wsp: {task}: that line did not reach the row's log: {e}");
        }
    }
}

/// Fetches `remote`'s `branch` and fast-forwards the trunk's to it. `Some` says
/// why the trunk is not level with the remote's.
fn follow(trunk: &Path, remote: &str, branch: &str) -> Option<String> {
    if git(trunk, &["remote", "get-url", remote]).is_none() {
        return Some(format!("there is no remote {remote} to fetch"));
    }
    let theirs = format!("refs/remotes/{remote}/{branch}");
    let mut fetch = wsp_base::calls::Command::new("git");
    fetch
        .arg("-C")
        .arg(trunk)
        .args(["fetch", "--quiet", remote, &format!("+refs/heads/{branch}:{theirs}")])
        .env_remove("GIT_INDEX_FILE")
        // Nobody is there to type a password.
        .env("GIT_TERMINAL_PROMPT", "0");
    if answer_within(fetch, FETCH_LIMIT).is_none() {
        return Some(format!("{branch} could not be fetched from {remote}"));
    }
    let own = ahead(trunk, &theirs, branch).len();
    if own > 0 {
        return Some(format!("it has {} that {remote}/{branch} lacks, so it was not fast-forwarded", n_commits(own)));
    }
    // `--no-autostash` over a `merge.autostash` in the config: uncommitted work
    // in the checkout is somebody's, and is never stashed (wsp-1012 d1).
    let said = git_ok(trunk, &["merge", "--ff-only", "--no-autostash", "--quiet", &theirs]).err()?;
    let incoming = git(trunk, &["diff", "--name-only", "--no-renames", branch, &theirs]).unwrap_or_default();
    let uncommitted = dirty_files(trunk).iter().any(|(_, path)| incoming.lines().any(|f| f == path));
    let why = match uncommitted {
        true => "uncommitted changes in its checkout stop the fast-forward",
        false => "it would not fast-forward",
    };
    Some(format!("{why} to {remote}/{branch}: {said}"))
}

/// The directory a workspace being opened on `task` should stand in.
///
/// The one seam `spawn` uses, and the reason any of this is worth building. A
/// rule an agent has to remember is a rule that gets skipped — that is written
/// down three times over on robustness-010, about naming paths, about announcing
/// first, and about the isolation build that became `wsp verify`. So the tree
/// is not something an agent asks for; it is where the pane is opened.
///
/// `root` is a project root out of the store and comes back the same shape, `~`
/// and all, because expanding paths is the backend's job and not this one's.
/// `None` is the honest answer to "nothing to isolate here": a root that is not
/// a git repository, or a repository on a detached HEAD with no trunk to branch
/// from. The caller opens the root itself and says so.
///
/// The two lines this prints are [`ensure`]'s finding rather than this
/// function's business, and they are printed **here** rather than returned
/// because this is the seam every tree that is not a `wsp checkout` is made
/// through, and a finding each caller has to remember to report is a finding
/// that goes unreported — robustness-010's lesson about rules an agent has to
/// remember, applied to a caller. See [`orphan`] for what is being said and
/// why nothing is done about it.
///
/// Where it lands, stated rather than assumed: `spawn` runs this in front of
/// its own output, so whoever asked for the agent reads it. `wsp resume` calls
/// it while building its picker and then clears the screen to draw, so the
/// line is written and not seen — that path reaches this only as a *fallback*
/// for a claim with no recorded cwd, and the same sentence is waiting on the
/// next `wsp checkout` of the task, which is where somebody is actually
/// deciding what to do with the work.
pub fn tree_for(store: &Store, root: &str, task: &str) -> Option<String> {
    let root = util::expand(root);
    let repo = toplevel(&root)?;
    let trunk = trunk(&repo)?;
    let branch = trunk_branch(&trunk)?;
    let dir = checkout_dir(&trunk, task);
    freshen(store, &trunk, &branch, task, &dir);
    // A branch already checked out in another worktree makes `add` refuse, which
    // is git declining to put two agents on one task — the same thing the claim
    // guard declines a moment later, and a good reason to fall back to the root
    // rather than to fail the spawn.
    let made = ensure(&repo, &dir, task, &branch).ok()?;
    if made.fresh {
        for line in crate::warm::clone_from(&trunk, &dir) {
            eprintln!("wsp: {line}");
        }
    }
    if let Some(o) = &made.orphan {
        eprintln!(
            "wsp: {task} was renumbered — branch {} still holds {} that {branch} has not, and this tree is not on it",
            o.branch,
            n_commits(o.commits)
        );
        eprintln!("wsp: nothing was taken from it — `git -C {} merge {}` if that work carries forward", util::contract(&dir), o.branch);
    }
    Some(util::contract(&dir))
}

/// `n commits`, singular at one.
///
/// One reader-facing phrase in one place: every line that reports outstanding
/// work counts the same thing and should count it the same way.
fn n_commits(n: usize) -> String {
    match n {
        1 => "1 commit".to_string(),
        n => format!("{n} commits"),
    }
}

/// Why a tree is finished with.
///
/// A distinction rather than a sentence, because the three are not equally sure
/// and [`sweep`] acts on only two of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Why {
    /// The task is closed. Somebody decided the work was over, which is the
    /// only fact here strong enough to remove a directory on — and it holds
    /// however much is in the tree, because that is a fact about the work.
    Closed,
    /// The branch is on the trunk **and** a running worklist has passed the
    /// group this task was in.
    ///
    /// **Read as a relaxation of [`Why::Idle`] this is wrong, and the next
    /// person to widen it will widen the wrong half.** The git question is
    /// identical and it has not moved an inch: nothing uncommitted, nothing the
    /// trunk has not got. What is added is *evidence*, and the whole of this
    /// variant is that evidence — a member of a group a worklist has declared
    /// finished is **not** the tree made thirty seconds ago for an agent that
    /// has not typed yet, because something put an agent on it and its work is
    /// on the trunk. So this is a strict **subset** of `Idle`, narrower than it
    /// rather than broader, and the only honest way to widen it is to widen
    /// what counts as a worklist having passed a group.
    ///
    /// The evidence arrives as a closure for the reason `closed` does: it is
    /// the store's fact rather than git's, and asking it here would put a
    /// second reading of "finished" beside [`crate::worklist`]'s, which is the
    /// duplication the whole worklist design exists to stop.
    Landed,
    /// Nothing uncommitted, and nothing the trunk has not got. Worth naming and
    /// never worth sweeping: it is exactly what the tree made thirty seconds ago
    /// for an agent that has not typed yet looks like.
    Idle,
}

impl Why {
    /// What to do about it — which is a different command for each, and the
    /// reason a caller reporting these has to know which one it is holding.
    ///
    /// `seated` overrides all three, and it is the whole of robustness-076 in one
    /// line: while an agent is still in a seat on this task, `--rm` and
    /// `--sweep` take the tree and leave the agent, the claim and the workspace
    /// standing. Naming them there is how the ending came to be half-done every
    /// time. [`crate::cmd_spawn::despawn`] is the verb that finishes it, and it
    /// removes the tree on the way.
    pub fn fix(&self, task: &str, seated: bool) -> String {
        match (self, seated) {
            (_, true) => despawn_hint(task),
            (Why::Closed | Why::Landed, false) => "`wsp checkout --sweep`".into(),
            (Why::Idle, false) => format!("`wsp checkout {task} --rm`"),
        }
    }
}

/// The verb that ends a piece of work, spelled out in one place.
///
/// Both the advice on a stale tree and the sweep's refusal point at it, and
/// they have to point at the same thing: while an agent is still in a seat on
/// this task, taking the tree leaves the agent, the claim and the workspace
/// standing, which is how the ending came to be half-done every time.
pub fn despawn_hint(task: &str) -> String {
    format!("`wsp despawn {task}`")
}

/// A tree that is finished with: which task's, why, and how to say so.
pub struct Stale {
    pub task: String,
    pub why: Why,
    /// The reason as a reader wants it, since only this function knows the name
    /// of the trunk branch it just compared against.
    pub note: String,
}

/// The trees under `root` that are finished with, and the reason each is.
///
/// The looking half: it reads and never touches anything, and [`sweep`] acts on
/// the part of what it finds that is sure enough to act on. This is what `wsp
/// doctor` reports, rather than a cleanup step at the end of a piece of work,
/// because that is the shape the evidence asks for: `git worktree list` held
/// four abandoned trees on 2026-08-16 and three more on the day before, ~132M of
/// them, and nobody was careless — a procedure run by hand at the end of a long
/// piece of work is a procedure that gets abandoned halfway when something more
/// interesting happens.
///
/// `closed` and `passed` are both asked of the store by the caller rather than
/// read here, because neither is git's: a tree whose task is done is finished
/// even if it has uncommitted work in it, which is a fact about the work; and
/// whether a worklist has passed the group a task was in is a fact about a
/// plan. See [`Why::Landed`] for what the second one is and is not.
pub fn stale(
    root: &Path,
    closed: &dyn Fn(&str) -> bool,
    passed: &dyn Fn(&str) -> bool,
) -> Vec<Stale> {
    let Some(trunk) = trunk(root) else { return Vec::new() };
    let Some(branch) = trunk_branch(&trunk) else { return Vec::new() };
    let Ok(entries) = std::fs::read_dir(trunk.join(WORKTREES)) else { return Vec::new() };

    let mut out: Vec<Stale> = Vec::new();
    for e in entries.flatten() {
        let dir = e.path();
        if !dir.join(".git").exists() {
            continue;
        }
        let Some(task) = dir.file_name().and_then(|s| s.to_str()).map(str::to_string) else {
            continue;
        };
        if let Ok(s) = judge(root, &branch, &task, &dir, closed(&task), passed(&task)) {
            out.push(s);
        }
    }
    out.sort_by(|a, b| a.task.cmp(&b.task));
    out
}

/// A branch with no working tree on it, and what it is holding.
///
/// The other half of the question [`stale`] answers. `stale` reads `.worktrees`
/// entries, so everything it can say is about a **directory**; what [`remove`]
/// leaves behind when it declines to delete a branch is a **ref**, and until
/// this nothing ever looked at one. Seven had collected in `~/claude/wsp` by
/// 2026-08-20 against eight live trees.
///
/// The cheap half of that is litter — a name whose commits are all on the trunk
/// — and the expensive half is *work*: [`remove`] keeps a branch precisely when
/// git refuses to delete it, which is precisely when it still holds commits.
/// The sweep that made it says so once, on stdout, and nothing mentions it
/// again.
pub struct Stray {
    /// The branch. A branch name and never assumed to be a task id, for the
    /// reason [`judge`] gives about reading it off a tree.
    pub branch: String,
    /// What the store makes of the name, which is the whole of the advice.
    pub whose: Whose,
    /// The commits it has that the trunk has not. Zero is litter: the work is
    /// on the trunk and the ref is all that is left of it.
    pub commits: usize,
}

/// What the store makes of a branch's name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Whose {
    /// A task the store still knows by this name. Nothing here is lost, only
    /// unattended: [`ensure`] reuses `refs/heads/<task>` when it is there, so
    /// `wsp checkout <name>` builds the tree again from this very branch.
    Task,
    /// An id a task used to have, carrying the id it has now.
    ///
    /// The expensive one, and the case [`remove`]'s own docs name and say they
    /// cannot repair: nobody types the old id any more, and `wsp checkout`
    /// under the new one cuts a fresh branch at the trunk tip, so commits left
    /// here are unreachable through wsp however long they sit there. Naming the
    /// current id is what makes the report actionable — it is the id the reader
    /// knows the work by.
    Former(String),
    /// Not wsp's, and left entirely alone. A person's own branch that happens
    /// to be merged is not litter because a tool did not make it, and this is
    /// the only thing standing between [`sweep`] and somebody's topic branch.
    Stranger,
}

/// The branches this repository has a working tree on.
///
/// From `git worktree list` rather than from the `.worktrees` directory,
/// because the question is whether **any** tree holds the branch: a tree
/// somebody made by hand elsewhere is still somebody working on it, and reading
/// our own directory would call that branch abandoned and take it. Detached
/// trees contribute nothing, which is right — they hold no branch.
fn worktree_branches(repo: &Path) -> BTreeSet<String> {
    git(repo, &["worktree", "list", "--porcelain"])
        .map(|out| {
            out.lines()
                .filter_map(|l| l.strip_prefix("branch refs/heads/"))
                .map(|b| b.trim().to_string())
                .collect()
        })
        .unwrap_or_default()
}

/// The branches under `repo` that no tree is on, and what each still holds.
///
/// The looking half again, and it reads and never touches anything — the same
/// division [`stale`] and [`sweep`] are built on. `whose` is the store's to
/// answer and comes in as a closure for the reason `closed` does: the rule is
/// worth testing and a store is not worth needing in order to test it.
///
/// The trunk's own branch drops out without a special case, because the trunk
/// is a working tree and [`worktree_branches`] sees it.
pub fn strays(repo: &Path, whose: &dyn Fn(&str) -> Whose) -> Vec<Stray> {
    let Some(trunk) = trunk(repo) else { return Vec::new() };
    let Some(onto) = trunk_branch(&trunk) else { return Vec::new() };
    let held = worktree_branches(repo);
    let Some(all) = git(repo, &["branch", "--format=%(refname:short)"]) else { return Vec::new() };

    let mut out: Vec<Stray> = Vec::new();
    for branch in all.lines().map(str::trim).filter(|b| !b.is_empty()) {
        if held.contains(branch) {
            continue;
        }
        let whose = whose(branch);
        if whose == Whose::Stranger {
            continue;
        }
        let commits = unlanded(repo, &onto, branch).len();
        out.push(Stray { branch: branch.to_string(), whose, commits });
    }
    out.sort_by(|a, b| a.branch.cmp(&b.branch));
    out
}

/// [`ahead`], less a branch whose tip a landing line on its row covers: a PR
/// merged by squash or rebase leaves the tip off the trunk (`wsp-513`). The
/// stale and gc decisions ask this, as do [`holding`] and the build-output
/// sweep; a commit past that tip is work again.
pub fn unlanded(repo: &Path, onto: &str, branch: &str) -> Vec<String> {
    let commits = ahead(repo, onto, branch);
    if !commits.is_empty() && merged_by_note(repo, branch) {
        return Vec::new();
    }
    commits
}

/// Whether the row `branch` is named for, open or archived, records its tip as merged.
fn merged_by_note(repo: &Path, branch: &str) -> bool {
    let Some(tip) = git(repo, &["rev-parse", "--verify", "--quiet", &format!("refs/heads/{branch}")]) else { return false };
    let store = Store::open();
    let id = tree_row(branch);
    store
        .find_task(id)
        .or_else(|| store.archived_task(id).map(|(t, _)| t))
        .is_some_and(|t| crate::lands::covers(&t, &tip))
}

/// Take a branch that has nothing left on it.
///
/// `-d` and never `-D`, which is [`remove`]'s guard reused rather than
/// restated: git refuses to delete a branch holding commits the trunk has not
/// got, so the worst this can do is lose a name whose every commit is on the
/// trunk. Asked of git rather than decided from [`Stray::commits`], because the
/// count was taken a moment ago and a ref is what is about to be destroyed.
///
/// **Run from the trunk**, and that is not incidental: `-d` compares against
/// whatever HEAD the directory it runs in is on. `--sweep` is run by an agent
/// standing in its own tree, so from there `-d` would be asking "is it merged
/// into *my task branch*" — which refuses in the safe direction for a branch
/// the trunk has and this one has not, and in the unsafe direction for one this
/// tree merged and the trunk never saw.
///
/// The one `-D` is a branch whose tip the row records as merged
/// ([`merged_by_note`]), which `-d` cannot see after a squash.
///
/// The guard is load-bearing beyond this function, and [`orphan`] is where that
/// is written down: a renumbered task's work lives on a branch of the id it had
/// then, with no tree, which is precisely what this is pointed at. The two rest
/// on one predicate — `ahead(trunk, branch)` — so widening either side without
/// the other is what would break it.
fn prune(trunk: &Path, branch: &str) -> bool {
    git(trunk, &["branch", "-d", branch]).is_some()
        || (merged_by_note(trunk, branch) && git(trunk, &["branch", "-D", branch]).is_some())
}

/// Whether one tree is finished with, and why — or, in the `Err`, why it is
/// not, in the words a caller that left it standing wants to print.
///
/// One definition, asked two ways: of every tree under a repository by
/// [`stale`], and of one named member of a group a worklist has passed by
/// [`sweep_passed`]. They have to agree for the same reason [`finished`] gives
/// — a barrier removing a tree and `doctor` calling it litter must be answering
/// the same question — and this is the only place the answer is worked out.
///
/// The order of the refusals is the order of what they cost to be wrong about.
/// `closed` comes first and outranks everything, including uncommitted work,
/// because somebody deciding the work is over is a fact about the work rather
/// than about the checkout; [`sweep`] then refuses on `dirty` separately, so
/// the strong reason still cannot take unsaved work with it.
///
/// **The branch is read off the tree rather than assumed to be the task's
/// name.** A tree made before its task was renumbered is on a branch of the id
/// it had then, and `ahead()` asked about a branch that does not exist answers
/// the same empty list as one that has landed — so guessing the name here would
/// read work that is still on a branch as work that is on the trunk, with a
/// directory removal on the end of it. That is the one conflation this whole
/// predicate is written to avoid, and a tree on no branch at all is refused
/// rather than guessed at for the same reason.
fn judge(repo: &Path, onto: &str, task: &str, dir: &Path, closed: bool, passed: bool) -> Result<Stale, String> {
    if closed {
        return Ok(Stale { task: task.to_string(), why: Why::Closed, note: "the task is closed".into() });
    }
    if dirty(dir) {
        return Err("uncommitted work in it".into());
    }
    // [`trunk_branch`] asked of a linked worktree is the branch that tree is
    // on, which is exactly what this wants: the tree names its own branch and
    // nothing here has to reconstruct it from the id. `onto` is the other one —
    // the trunk's branch, which is what landing puts the work on.
    let Some(branch) = trunk_branch(dir) else {
        return Err("on a detached HEAD — no branch to compare with the trunk".into());
    };
    let commits = unlanded(repo, onto, &branch);
    if !commits.is_empty() {
        return Err(format!("{} on {branch} that {onto} has not got", n_commits(commits.len())));
    }
    let why = if passed { Why::Landed } else { Why::Idle };
    let note = match why {
        Why::Landed => format!("a worklist has passed the group it was in, and nothing {onto} has not got"),
        _ => format!("nothing uncommitted and nothing {onto} has not got"),
    };
    Ok(Stale { task: task.to_string(), why, note })
}

/// Take a tree away, leaving the branch if it still holds work.
///
/// The one place a checkout is destroyed, so that `--rm` and [`sweep`] cannot
/// come to disagree about what removing one means. `--force` on the `worktree
/// remove` and the `remove_dir_all` after it are there because the caller has
/// already decided — whoever calls this has looked at [`dirty`] and either
/// found nothing or been told to go ahead anyway.
///
/// `-d` and not `-D` on the branch: a branch git will not delete is one holding
/// commits the trunk has not got, and that is work rather than litter. Left
/// behind, `checkout` finds it again and rebuilds the tree from it, which is
/// what makes removing a tree recoverable and reopening a task cheap.
///
/// **The branch is read off the tree, before the tree goes, rather than taken
/// from the task's name** — [`judge`]'s rule, arriving here late, and read in
/// this one function rather than asked of each of its four callers. A tree made
/// before its task was renumbered is on a branch of the id it had then, so
/// `branch -d <task>` named a branch that does not exist: it deleted nothing
/// and reported *kept* — "it has commits the trunk has not" — over a branch
/// that had landed everything it held, on every removal of a renumbered task's
/// tree.
///
/// What that leaves behind is worse than the false line, and reading the name
/// here does not repair it. [`checkout_dir`] finds an old id only while its
/// *directory* stands, so once the tree is gone `wsp checkout` under the new id
/// cuts a fresh branch at the trunk tip and unlanded commits are unreachable
/// through wsp — which is exactly the recovery [`discard`] declines to refuse on
/// the strength of. The name carried out to the caller is half the answer: it
/// makes the line that says where the work went name a branch somebody can
/// check out. The other half is [`strays`], which finds that branch again on
/// every `doctor` afterwards, because a name printed once is a name that has
/// scrolled away by the time anybody wants it.
pub fn remove(repo: &Path, dir: &Path) -> Removed {
    let existed = dir.exists();
    // The tree's own teardown, while the tree is still there to run it in.
    crate::at_stop::before(repo, dir);
    // Before the removal: a tree that has gone cannot be asked what it was on.
    // `None` is a detached HEAD, where there is no branch to keep and nothing
    // to delete — [`judge`] refuses such a tree, so only `--rm` reaches here
    // with one.
    let branch = trunk_branch(dir);
    let _ = git(repo, &["worktree", "remove", "--force", &dir.display().to_string()]);
    let _ = std::fs::remove_dir_all(dir);
    let _ = git(repo, &["worktree", "prune"]);
    // From the trunk, not from `repo`: `-d` compares against the HEAD of the
    // directory it runs in, and `repo` is whatever the caller was standing in —
    // for `--sweep` and `--rm` that is routinely an agent's own task tree. See
    // [`prune`], which is the same one-line rule from the other direction.
    let at = trunk(repo).unwrap_or_else(|| repo.to_path_buf());
    let kept = branch.filter(|b| !prune(&at, b));
    Removed { existed, kept }
}

/// The same answer [`remove`] would give, without giving it.
///
/// `-n` on `--rm` is only worth having if what it prints is what happens when
/// you drop the flag, and the two lines a removal prints are *whether there was
/// a tree* and *whether the branch outlives it*. The first is a directory that
/// is either there or not. The second is the one that could lie, and it cannot,
/// because both readings key on the same question — [`remove`] keeps the branch
/// exactly when `git branch -d` refuses it, and `git branch -d` refuses exactly
/// a branch holding commits the trunk has not got, which is [`ahead`]. That
/// equivalence is already written down at the top of [`strays`] and is load
/// bearing in both directions; this is the second place that leans on it.
///
/// The branch is read off the tree for [`remove`]'s reason and not taken from
/// the task's id: a tree made before its task was renumbered is on a branch of
/// the id it had then, and a prediction naming a branch that does not exist
/// would print *kept* over work that has all landed, or nothing over work that
/// has not.
fn foresee(repo: &Path, dir: &Path, onto: &str) -> Removed {
    let at = trunk(repo).unwrap_or_else(|| repo.to_path_buf());
    let kept = trunk_branch(dir).filter(|b| !unlanded(&at, onto, b).is_empty());
    Removed { existed: dir.exists(), kept }
}

pub struct Removed {
    existed: bool,
    /// The branch that outlived the tree, named rather than flagged: it is what
    /// a reader has to type to get the work back, and it is not always the
    /// task's id. `None` is a branch that went with the tree, having nothing
    /// the trunk had not got.
    pub kept: Option<String>,
}

/// What one sweep did, and what it declined to do.
#[derive(Default)]
pub struct Swept {
    /// Tasks whose trees went.
    pub removed: Vec<String>,
    /// The branches that outlived their tree because they still hold commits
    /// the trunk has not got. Branch names and not task ids: a renumbered task
    /// works on a branch of the id it had then, and this is the name somebody
    /// getting the work back has to type.
    pub branches: Vec<String>,
    /// Tasks left alone, and why. Reported rather than silent: a sweep that
    /// quietly skips things is one nobody can tell from a sweep that found
    /// nothing.
    pub kept: Vec<(String, String)>,
    /// Branches whose tree had already gone before this sweep ran, taken
    /// because their work is on the trunk. Separate from `branches` on
    /// provenance rather than on kind: these are what an *earlier* removal left
    /// behind, which is why nothing has mentioned them since.
    pub pruned: Vec<String>,
    /// Branches with no tree that still hold work. Named and never taken, for
    /// the same reason [`remove`] left them there in the first place.
    pub stranded: Vec<Stray>,
}

/// Remove the trees there is evidence about, and say what was left standing.
///
/// The acting half of [`stale`], and deliberately narrower than it:
/// [`Why::Closed`] and [`Why::Landed`] are swept and [`Why::Idle`] is not,
/// because a closed task is somebody's decision and a landed member of a passed
/// group is a worklist's, while an idle tree is a guess about a directory.
/// Three further refusals, all in the direction of leaving a tree that could
/// have gone rather than removing one that could not:
///
/// - `busy` is the world outside git — a claim still held, a pane standing in
///   the tree, the caller's own cwd — and comes in as a closure so the rule can
///   be tested without a store or a live backend, the same bargain [`stale`]
///   makes with `closed`.
/// - Uncommitted work stops the removal even though a closed task means the
///   tree is finished with. What a branch holds comes back with `wsp checkout`;
///   what was never committed does not come back at all, and this is the one
///   thing here that is not recoverable.
/// - A tree whose task the store has never heard of is not swept, because the
///   sweep would then read a store pointed somewhere else as a repository full
///   of litter. The caller decides what "closed" means, and the answer for an
///   unknown id is no.
///
/// # And the branches, which are the same leak one layer down
///
/// Removing a tree does not always remove its branch — [`remove`] keeps one git
/// refuses to delete — so this verb has been *creating* litter [`stale`] cannot
/// see for as long as it has existed, seven refs' worth in `~/claude/wsp`. The
/// branch half is [`strays`], and the two refusals it makes are the two above
/// in different clothes: a branch still holding work is named and never taken,
/// and a branch that is not wsp's is not touched at all.
pub fn sweep(
    root: &Path,
    closed: &dyn Fn(&str) -> bool,
    passed: &dyn Fn(&str) -> bool,
    whose: &dyn Fn(&str) -> Whose,
    busy: &dyn Fn(&str) -> Option<String>,
    dry: bool,
) -> Swept {
    let mut out = Swept::default();
    let Some(trunk) = trunk(root) else { return out };
    // Before the trees go, so the two halves cannot report the same branch
    // twice: what this run is about to leave behind comes back on `branches`,
    // and `strays` is what some earlier run left and nothing has said since.
    for s in strays(root, whose) {
        if s.commits > 0 {
            out.stranded.push(s);
            continue;
        }
        // No `busy` question, because there is nothing to be busy in. A tree is
        // a place an agent can be standing; a ref whose every commit is on the
        // trunk is a name, and `wsp checkout` cuts an identical branch for
        // whoever comes back to the task.
        if dry || prune(&trunk, &s.branch) {
            out.pruned.push(s.branch);
        }
    }
    for s in stale(root, closed, passed) {
        if s.why == Why::Idle {
            continue;
        }
        if let Some(why) = busy(&s.task) {
            out.kept.push((s.task, why));
            continue;
        }
        let dir = checkout_dir(&trunk, &s.task);
        if dirty(&dir) {
            out.kept.push((s.task, "uncommitted work in it".into()));
            continue;
        }
        if !dry {
            if let Some(branch) = remove(root, &dir).kept {
                out.branches.push(branch);
            }
        }
        out.removed.push(s.task);
    }
    out
}

/// One member of a group a worklist has passed, and where its work lands.
///
/// The trunk and its branch are resolved by the caller rather than looked up
/// here, because the caller had to resolve both already: they are what it
/// compared the member's branch against to decide the group was finished at
/// all. That is [`crate::worklist::Repos`], which holds one answer per project
/// across a whole position walk.
///
/// Marked dead until `wsp worklist go` lands, which is the convention
/// [`crate::worklist`] states: the attribute is the marker for "its caller has
/// not landed yet", not for something nobody wants.
pub struct Passed {
    pub task: String,
    pub trunk: PathBuf,
    pub trunk_branch: String,
}

/// Remove the trees of the members of a group a worklist has passed.
///
/// The other shape of [`sweep`], and the reason there are two: `sweep` walks
/// one repository's `.worktrees` and asks about everything in it, and a group's
/// members are named, few, and routinely in different repositories — a worklist
/// references tasks across projects, which is the whole point of it. Walking
/// every repository any member lives in would sweep trees belonging to work
/// nobody at this barrier has anything to do with, which is a blast radius a
/// governor did not ask for.
///
/// Every refusal `sweep` makes is made here, and one of them matters more than
/// the rest. **A member still holding a claim is named rather than swept** —
/// `busy` answers for it, and the answer carries the [`despawn_hint`] to run,
/// because an agent still holding its claim is an agent still in the room and
/// taking its tree leaves it standing in a directory that is gone.
/// **Uncommitted work stops the removal**, unchanged and not overridable from
/// here: a branch brings every commit back and brings nothing that was never
/// committed, and this is the one thing in the whole arrangement that does not
/// come back.
///
/// And the licence is checked per tree rather than taken on the caller's word.
/// The caller has just established that the group is finished, so it would be
/// reasonable to trust it — but between that walk and this one an agent can
/// commit, and this is the end of the design that destroys directories. So each
/// tree is asked [`judge`] with `passed` true, and a tree that is somehow ahead
/// of the trunk comes back [`Why::Idle`]'s way: kept, and named with what it is
/// holding.
///
/// A member with no tree is not a finding. Most of them will have none: a tree
/// swept at an earlier barrier, or work that never took a checkout at all.
pub fn sweep_passed(
    members: &[Passed],
    closed: &dyn Fn(&str) -> bool,
    busy: &dyn Fn(&str, &Path) -> Option<String>,
    dry: bool,
) -> Swept {
    let mut out = Swept::default();
    for m in members {
        let dir = checkout_dir(&m.trunk, &m.task);
        if !dir.join(".git").exists() {
            continue;
        }
        if let Some(why) = busy(&m.task, &dir) {
            out.kept.push((m.task.clone(), why));
            continue;
        }
        match judge(&m.trunk, &m.trunk_branch, &m.task, &dir, closed(&m.task), true) {
            Err(why) => out.kept.push((m.task.clone(), why)),
            Ok(_) => {
                if let Some(branch) = (!dry).then(|| remove(&m.trunk, &dir).kept).flatten() {
                    out.branches.push(branch);
                }
                out.removed.push(m.task.clone());
            }
        }
    }
    out
}

/// The trees a closed row may have under these trunks: its own, and its legs'
/// (`<id>.<leg>`), each named so [`sweep_passed`] finds it.
///
/// The row's own goes in whether or not its directory is there — `sweep_passed`
/// skips one that is not, and resolves a tree made under a former id through
/// [`checkout_dir`] — and the legs are read off the directory, since nothing
/// else names them once the row is closed.
fn closed_members(trunks: &[(PathBuf, String)], id: &str) -> Vec<Passed> {
    let mut out = Vec::new();
    for (trunk, branch) in trunks {
        let mut names = vec![id.to_string()];
        let legs = std::fs::read_dir(trunk.join(WORKTREES))
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n != id && tree_row(n) == id);
        names.extend(legs);
        names.sort();
        out.extend(names.into_iter().map(|task| Passed { task, trunk: trunk.clone(), trunk_branch: branch.clone() }));
    }
    out
}

/// Take the trees of rows that have just been closed, where their work is on
/// the trunk. `wsp-305`.
///
/// **A closed row kept its tree and branch forever.** Only `despawn` and a
/// hand `--sweep` removed one, so a row closed with `wsp done`, or by a run
/// ending, left its tree under `.worktrees/` until somebody swept: compound
/// held 18 trees on 2026-10-19, six of them done rows'. Closing is the moment
/// the evidence arrives, so it is the moment the tree goes.
///
/// **Narrower than `--sweep`, which takes a closed row's tree whatever its
/// branch holds.** Here the row being closed is not licence enough: the tree is
/// taken only on [`sweep_passed`]'s rule with nothing closed — nothing
/// uncommitted, nothing on the branch the trunk has not got, nobody standing in
/// it (`compound-320`: a window launched from the tree is still running in it),
/// no claim held. A row closed over unlanded work is a decision somebody may
/// not have meant to make about that work, and `--sweep` is still there to
/// make it on purpose.
///
/// Every root the row's project names, not where the caller stands: `done` is
/// typed from anywhere, and most often by somebody who was never in the tree.
pub fn sweep_closed(store: &Store, ids: &[String], dry: bool) -> Swept {
    sweep_closed_with(store, ids, None, dry)
}

/// [`sweep_closed`] with who is standing where answered by `busy` when given,
/// and by a census of the live backends when not (`wsp-548`).
pub fn sweep_closed_with(store: &Store, ids: &[String], busy: Option<&dyn Fn(&str, &Path) -> Option<String>>, dry: bool) -> Swept {
    let index = crate::resolve::Index::new(store.projects());
    let mut members = Vec::new();
    for id in ids {
        let Some(project) = store.task(id).and_then(|t| t.project) else { continue };
        let mut trunks: Vec<(PathBuf, String)> = Vec::new();
        for r in index.roots_of(&project).unwrap_or_default() {
            let Some(t) = toplevel(&util::expand(&r)).and_then(|repo| trunk(&repo)) else { continue };
            let Some(b) = trunk_branch(&t) else { continue };
            let real = util::real(&t.display().to_string());
            if !trunks.iter().any(|(x, _)| util::real(&x.display().to_string()) == real) {
                trunks.push((t, b));
            }
        }
        members.extend(closed_members(&trunks, id));
    }
    // Only the trees on disk, so a row that never took one asks no backend
    // who is standing anywhere: most closes are that, and the census is not
    // free.
    members.retain(|m| checkout_dir(&m.trunk, &m.task).join(".git").exists());
    if members.is_empty() {
        return Swept::default();
    }
    match busy {
        Some(busy) => sweep_passed(&members, &|_| false, busy, dry),
        None => {
            let occupied = Occupied::now(store);
            sweep_passed(&members, &|_| false, &|t, d| occupied.of(t, d), dry)
        }
    }
}

/// What [`sweep_closed`] did, in lines: nothing for a row that had no tree.
pub fn closed_lines(out: &Swept) -> Vec<String> {
    let mut lines: Vec<String> = out.removed.iter().map(|t| format!("removed {t}'s tree — its work is on the trunk")).collect();
    lines.extend(out.branches.iter().map(|b| format!("branch {b} kept — it has commits the trunk has not")));
    lines.extend(out.kept.iter().map(|(t, why)| format!("kept {t}'s tree — {why}")));
    lines
}

/// Every backend wsp can spawn onto, asked who is standing where — the same
/// merge `cmd_spawn::swept_up` builds for `despawn`'s tree check
/// (`compound-111`), pulled out here because `Occupied` is now a second caller
/// of the identical question and a second hand-assembled copy is exactly the
/// hand-kept list this codebase keeps warning itself about.
///
/// Two backends, asked independently rather than through `local_backends()`'s
/// `&dyn Place` fold: `locate_seat` answers "does *this named seat* exist",
/// and the question here is "does *any* seat's cwd fall under this tree" —
/// a census, not a lookup, so a `Place` object gains nothing a raw
/// `(id, cwd)` pair doesn't already have.
///
/// **A backend that is not there answers nothing**, so its half of the merge is
/// simply empty when the socket is down. A backend that IS there and errors, or
/// a compound census that errors, is a different fact — the direction to fail
/// in is `sync.rs:41`'s: silence is not evidence that nobody is standing in
/// the tree, so either error becomes the one `Err` for the whole merge, and
/// every tree this run checks is kept on it rather than some trees seeing the
/// error and others silently not.
pub fn who_is_standing() -> Result<Vec<(String, String)>, String> {
    crate::place_compound::Compound::new()
        .census()
        .map(|c| c.seats().map(|s| (s.seat.as_str().to_string(), s.cwd.clone())).collect())
        .map_err(|e| format!("compound did not say who is standing in it: {e}"))
}

/// Who is still in a tree, which is everything about a sweep that is not git's
/// to answer.
///
/// One rule, read once and asked of many trees, because `--sweep` and the
/// barrier are looking at the same directories and two answers to "is anybody
/// in there" is how a tree comes to be taken out from under somebody. Three
/// facts in the order they are sure: the caller's own cwd, a seat
/// [`who_is_standing`] reports standing in the tree — backend or compound, not
/// backend alone — and a claim still held.
///
/// All three refuse in the safe direction — they keep a tree that could have
/// gone — and none of them can be made wrong by a backend having a bad moment;
/// an unreadable backend is the one case that keeps every tree this call is
/// asked about, not just the one it happened to be asked about first.
pub struct Occupied {
    here: PathBuf,
    seen: Result<Vec<(String, String)>, String>,
    claimed: Vec<String>,
}

impl Occupied {
    pub fn now(store: &Store) -> Occupied {
        let here = std::env::current_dir().map(|c| util::real(&c.display().to_string())).unwrap_or_default();
        Occupied { here, seen: who_is_standing(), claimed: store.claims().keys().cloned().collect() }
    }

    /// Why `task`'s tree at `dir` has to be left standing, or `None`.
    pub fn of(&self, task: &str, dir: &Path) -> Option<String> {
        let dir = util::real(&dir.display().to_string());
        if self.here.starts_with(&dir) {
            return Some("you are standing in it".into());
        }
        match &self.seen {
            Ok(rows) => {
                if let Some((id, _)) = rows.iter().find(|(_, cwd)| util::real(cwd).starts_with(&dir)) {
                    return Some(format!("{id} is standing in it"));
                }
            }
            // A backend that will not answer is not evidence nobody is
            // standing in the tree — keep it, and name why, exactly as
            // `swept_up`'s equivalent does for `despawn`.
            Err(why) => return Some(why.clone()),
        }
        // A claim on a tree that is finished with is unusual and it is still
        // somebody: the agent that did the work and has not let go of it yet.
        // Naming the verb rather than the fact is the difference between a
        // report and something a governor can act on without going to look.
        self.claimed
            .iter()
            .any(|t| t == task)
            .then(|| format!("still claimed — {} ends it", despawn_hint(task)))
    }
}

/// What ending a piece of work did to its tree.
///
/// Three answers rather than a boolean, because the reader of a `despawn` has
/// to be able to tell the tree that was never there from the one that is still
/// standing — and the second is the only one that needs them to do something.
/// Reporting them the same way is the fault this whole verb was written
/// against: a step that says it finished when it did nothing.
pub enum Tree {
    /// No tree for this task in any repository it could be in. The ordinary
    /// answer for work that never took a checkout.
    Absent,
    /// Gone, and the branch that outlived it, if one did — named, because it
    /// is what somebody has to type to get the work back and it is not always
    /// the task's id.
    Removed { path: String, kept: Option<String> },
    /// Left standing, and why — always a reason the caller can act on.
    Kept { path: String, why: String },
}

/// Take away the tree for `task`, if there is one and nothing says not to.
///
/// The other end of [`tree_for`]: `checkout` puts the tree there when work is
/// placed on a task, and this takes it away when the work is ended. Both are
/// called by `spawn` and `despawn` rather than by the agent, for the reason
/// [`tree_for`] gives — a cleanup step an agent has to remember is one that is
/// skipped, and the evidence on robustness-076 is eighteen trees left standing
/// after a single overnight batch.
///
/// The refusals are `--rm`'s, and deliberately not the sweep's. Uncommitted
/// work is the one thing removing a tree destroys for good, so it stops this;
/// commits the trunk has not got do *not*, because [`remove`] leaves the branch
/// behind and `wsp checkout` builds the tree again from it. Nothing here is
/// overridable — a caller who wants a dirty tree gone can say so where saying
/// it is the whole point of the command, `wsp checkout <id> --rm --force`.
///
/// `standing` is the world outside git — the caller's own cwd, a pane in the
/// tree — and comes in as a closure for the reason [`sweep`]'s `busy` does: the
/// rule is worth testing and a live backend is not worth needing in order to test
/// it.
pub fn discard(
    repos: Vec<PathBuf>,
    task: &str,
    standing: &dyn Fn(&Path) -> Option<String>,
) -> Tree {
    // No usable repository is no tree, not an error: `pick` only fails when
    // there was nowhere to look, and nowhere to look is nothing to remove.
    let Ok(w) = pick(repos, task) else { return Tree::Absent };
    if !w.dir.join(".git").exists() {
        return Tree::Absent;
    }
    let path = util::contract(&w.dir);
    if let Some(why) = standing(&w.dir) {
        return Tree::Kept { path, why };
    }
    if dirty(&w.dir) {
        return Tree::Kept {
            path,
            why: format!("uncommitted work in it — `wsp checkout {task} --rm --force` to lose it"),
        };
    }
    Tree::Removed { path, kept: remove(&w.repo, &w.dir).kept }
}

/// The file in a tree's git directory (so never in the tree) naming the
/// untracked paths its check steps created, a `step<TAB>path` line each.
const CHECK_WROTE: &str = "wsp-check-wrote";

fn check_wrote_file(dir: &Path) -> Option<PathBuf> {
    git(dir, &["rev-parse", "--absolute-git-dir"]).map(|d| PathBuf::from(d.trim()).join(CHECK_WROTE))
}

/// Path → the step that created it, as [`note_check_wrote`] left it.
fn check_wrote(file: &Path) -> BTreeMap<String, String> {
    let text = std::fs::read_to_string(file).unwrap_or_default();
    text.lines().filter_map(|l| l.split_once('\t')).map(|(step, path)| (path.to_string(), step.to_string())).collect()
}

/// The untracked paths of a tree, as `git status` spells them, or `None` where
/// git cannot be read: an empty set would say that nothing was there before a
/// step. It takes no index lock: it is asked around every check step, beside a
/// seat's commits.
pub fn untracked_paths(dir: &Path) -> Option<BTreeSet<String>> {
    untracked_in(dir, "all")
}

fn untracked_in(dir: &Path, mode: &str) -> Option<BTreeSet<String>> {
    let mode = format!("--untracked-files={mode}");
    let out = git(dir, &["--no-optional-locks", "status", "--porcelain", &mode])?;
    Some(out.lines().filter_map(|l| l.strip_prefix("?? ")).map(|p| p.trim().to_string()).collect())
}

/// Records what the check step `step` created in `dir`: untracked after it and
/// not `before` it (`wsp-848`). An entry whose path was gone by then is dropped.
/// Where either reading failed, nothing is recorded: the member's own files
/// would be taken for the step's.
pub fn note_check_wrote(dir: &Path, step: &str, before: Option<&BTreeSet<String>>) {
    let (Some(before), Some(after)) = (before, untracked_paths(dir)) else { return };
    let Some(file) = check_wrote_file(dir) else { return };
    let mut wrote = check_wrote(&file);
    wrote.retain(|path, _| before.contains(path));
    for path in after.difference(before) {
        wrote.insert(path.clone(), step.replace(['\t', '\n'], " "));
    }
    if wrote.is_empty() {
        let _ = std::fs::remove_file(file);
        return;
    }
    let text: String = wrote.iter().map(|(path, step)| format!("{step}\t{path}\n")).collect();
    let _ = std::fs::write(file, text);
}

/// How many names one line of a send-back lists before it counts the rest.
const NAMED: usize = 8;

fn capped(names: &[&str]) -> String {
    let mut out = names.iter().take(NAMED).copied().collect::<Vec<_>>().join(", ");
    if names.len() > NAMED {
        out.push_str(&format!(" and {} more", names.len() - NAMED));
    }
    out
}

/// What to call a path a check step created: the outermost directory over it
/// that holds nothing tracked (`dirs`, as `git status` collapses them) and none
/// of the member's `own` paths, else the path itself.
fn named_as<'a>(path: &'a str, dirs: &BTreeSet<String>, own: &BTreeSet<&str>) -> &'a str {
    // `git status` quotes a path with a space in it, and not its directory.
    let bare = path.trim_matches('"');
    let Some(top) = dirs.iter().map(|d| d.trim_matches('"')).find(|d| d.ends_with('/') && bare.starts_with(d)) else {
        return path;
    };
    bare.match_indices('/')
        .map(|(i, _)| &bare[..=i])
        .filter(|d| d.len() >= top.len())
        .find(|d| !own.range::<&str, _>(*d..).next().is_some_and(|o| o.starts_with(d)))
        .unwrap_or(path)
}

/// `files` (`git status` entries of `dir`) split by the tree's record of what
/// its check steps created: a line for each set of steps naming their paths,
/// and the entries that are no check's. A directory the checks made is named
/// once, and each list is capped: a build directory is thousands of files.
fn check_split<'a>(dir: &Path, files: &'a [(String, String)]) -> (Vec<String>, Vec<&'a (String, String)>) {
    let wrote = check_wrote_file(dir).map(|f| check_wrote(&f)).unwrap_or_default();
    let mut theirs: Vec<(&str, &str)> = Vec::new();
    let mut rest: Vec<&(String, String)> = Vec::new();
    for entry in files {
        let (code, path) = entry;
        match wrote.get_key_value(path).filter(|_| code == "??") {
            Some((_, step)) => theirs.push((path, step)),
            None => rest.push(entry),
        }
    }
    if theirs.is_empty() {
        return (Vec::new(), rest);
    }
    let dirs = untracked_in(dir, "normal").unwrap_or_default();
    let owned: BTreeSet<&str> = rest.iter().map(|(_, p)| p.trim_matches('"')).collect();
    let mut steps_of: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for (path, step) in theirs {
        steps_of.entry(named_as(path, &dirs, &owned)).or_default().insert(step);
    }
    let mut by_steps: BTreeMap<BTreeSet<&str>, Vec<&str>> = BTreeMap::new();
    for (name, steps) in steps_of {
        by_steps.entry(steps).or_default().push(name);
    }
    let lines = by_steps
        .into_iter()
        .map(|(steps, mut names)| {
            // Directories first, so loose files never count one of them away.
            names.sort_by_key(|n| !n.ends_with('/'));
            let s = if steps.len() == 1 { "" } else { "s" };
            let steps = steps.iter().map(|n| format!("`{n}`")).collect::<Vec<_>>().join(", ");
            format!("\n  written by check step{s} {steps}, not your work: {}", capped(&names))
        })
        .collect();
    (lines, rest)
}

/// What every refusal says to do with a path a check step created.
const CHECKS_OWN: &str = "do not commit what a check step wrote: look, delete what it wrote, and have it write under $WSP_SCRATCH";

/// What to say of a dirty tree some of whose paths a check step created: what
/// to do, then what else is uncommitted, then whose the rest are. `None` where
/// none of them is a check's.
fn check_wrote_said(dir: &Path) -> Option<String> {
    let files = dirty_files(dir);
    let (theirs, own) = check_split(dir, &files);
    if theirs.is_empty() {
        return None;
    }
    let mut out = format!("\n  {CHECKS_OWN}; then `wsp submit` again");
    if !own.is_empty() {
        let own: Vec<&str> = own.iter().map(|(_, p)| p.as_str()).collect();
        out.push_str(&format!("\n  also uncommitted, and no check's — commit what is work (`wsp commit-help`): {}", capped(&own)));
    }
    out.extend(theirs);
    Some(out)
}

/// Whether a tree has anything uncommitted, tracked or not.
fn dirty(dir: &Path) -> bool {
    uncommitted(dir) > 0
}

/// How many paths in a tree are uncommitted, tracked or not — `0` for a tree
/// git cannot read, which is the same answer [`dirty`] has always given it.
pub fn uncommitted(dir: &Path) -> usize {
    git(dir, &["status", "--porcelain", "--untracked-files=all"])
        .map(|s| s.lines().filter(|l| !l.trim().is_empty()).count())
        .unwrap_or(0)
}

/// Whether a tree's whole quarrel with HEAD is in its **index**, with every
/// file on disk matching HEAD exactly.
///
/// This is the state `wsp commit-help` leaves behind by design and says
/// nothing about at the moment it bites. Step 1 mandates a private
/// `GIT_INDEX_FILE`, correctly — `git add` otherwise writes to one
/// `.git/index` for everybody standing in the tree. Commit against it and HEAD
/// moves while the shared index still holds the tree from *before*, so
/// `git status` reports `MM` and git reports, truthfully about itself and
/// misleadingly to a reader, *"Your local changes to the following files would
/// be overwritten by merge"*.
///
/// **There are no local changes.** `git diff HEAD` is empty and the working
/// tree is byte-for-byte HEAD; "local changes" means a working tree to the
/// person reading it, and on 2026-08-19 that sentence sent two agents hunting
/// a change that did not exist — `worklist-020` reached three wrong
/// conclusions in a row from believing it, and `worklist-013` reached the same
/// wrong one independently. So [`land`] asks this before it repeats git's
/// wording, and names `git reset`, which clears the index and touches no file.
///
/// # What this deliberately does not do
///
/// It does not reset anything. The index is *shared*, so a reset here would
/// discard whatever another agent had staged — no file content, but somebody's
/// intent, and this design's rule is that destroying a record is asked for and
/// never automatic (`robustness-090` d1). Diagnosing costs two `git` calls on
/// a path that has already failed; deciding costs somebody their staging.
///
/// Untracked files are not consulted, because they are not what a fast-forward
/// refuses over — git names those separately, in a different sentence. The one
/// caller that *does* need them excluded checks for them itself, where the
/// difference between "your files" and "your index" is the message.
fn index_only(dir: &Path) -> bool {
    // `git` strips `GIT_INDEX_FILE`, which is exactly what is wanted: the index
    // in question is the shared `.git/index`, never the private one a caller
    // partway through the commit procedure has exported. See
    // [`crate::cmd_verify::git`], and [`crate::cmd_agent::doctor`], which asks
    // a neighbouring question of every declared root for the same reason.
    git(dir, &["diff", "--quiet", "HEAD"]).is_some()
        && git(dir, &["diff", "--cached", "--quiet", "HEAD"]).is_none()
}

/// Whether anything in `dir` is untracked and not ignored.
fn untracked(dir: &Path) -> bool {
    git(dir, &["ls-files", "--others", "--exclude-standard"])
        .map(|s| !s.trim().is_empty())
        .unwrap_or(false)
}

/// The commits on `branch` that the trunk does not have, newest first.
///
/// `pub` for the worklist barrier, which asks this same question of
/// every member of a group and opens on the answer. Nothing about it changed
/// to leave the module — but note what it cannot tell a caller from here: a
/// branch that does not exist is not an error to `git log`, so the answer for
/// one is the same empty list as for one that has landed. `land` and [`stale`]
/// both hold a tree, so a branch is a given for them;
/// [`crate::worklist::Landing`] does not and asks first.
pub fn ahead(repo: &Path, trunk_branch: &str, branch: &str) -> Vec<String> {
    git(repo, &["log", "--format=%h %s", &format!("{trunk_branch}..{branch}")])
        .map(|s| s.lines().map(|l| l.trim().to_string()).filter(|l| !l.is_empty()).collect())
        .unwrap_or_default()
}

/// Whether the row's work ever reached `branch`, by its reflog: a commit made on
/// it, or a leg or piece of `row` ([`own_part`]) joined into it, which may be a
/// fast-forward that makes no commit there. A branch cut and never committed on
/// has only its creation, and the fast-forwards and rebases that keep it level
/// with the trunk add no work of its own.
pub fn committed_on(repo: &Path, branch: &str, row: &[&str]) -> bool {
    const MADE: [&str; 4] = ["commit", "cherry-pick", "revert", "am"];
    git(repo, &["reflog", "show", "--format=%gs", &format!("refs/heads/{branch}")]).is_some_and(|said| {
        said.lines().any(|l| {
            l.split([':', ' ']).next().is_some_and(|action| MADE.contains(&action))
                || l.strip_prefix("merge ").and_then(|m| m.split_once(':')).is_some_and(|(from, _)| own_part(from, row))
        })
    })
}

/// What each landed branch put on the trunk, read back off the trunk's reflog.
///
/// The worklist barrier's one piece of feedback about how a group was composed:
/// *do not put two tasks that touch the same file in one group* is advice
/// nothing enforces, and the `batch`'s evidence for it was an **absence** — no
/// land-time conflicts across fifteen agents — which cannot be acted on. This
/// is an observation instead, and it arrives at the barrier, which is exactly
/// when the next group is being composed.
///
/// # Why the reflog and not the branch
///
/// After [`land`] the question has no answer left in the graph. `land` rebases
/// the branch onto the trunk and fast-forwards the trunk onto it, so by the
/// time a barrier asks, the branch's commits **are** the trunk's history: the
/// merge base of the two is the branch tip, `trunk..branch` is empty, and
/// `merge-base --fork-point` answers with the tip itself. Nothing about a
/// landed branch says where it began.
///
/// The trunk's reflog does, exactly and cheaply. Every land is one
/// fast-forward, so the entry that **names this branch** has the trunk's
/// previous value in the entry below it, and the diff between the two is
/// precisely what this branch added — whoever else landed in between, and
/// however many times it was rebased on the way. Measured against a repository
/// with an unrelated commit landing between two members and all three rebased:
/// each member came back with its own files and no one else's.
///
/// And the branch itself need not still be there, which is the other half of
/// why this is not read off a ref: a member is closed by removing its tree,
/// and [`remove`] then deletes the branch with `git branch -d`, which succeeds
/// *because* the work is merged. The reflog outlives all of it. See
/// [`Landings::files`] for the lookup that follows from that.
///
/// The reflog is read **once for the repository** and one `git diff
/// --name-only` is spent per land — usually one per member, and the live trunk
/// has no member above five — which is what makes this affordable to do for a
/// whole group.
///
/// # What it cannot answer, and why that is said out loud
///
/// A reflog is local, is not in the repository anybody clones, and expires.
/// None of that bites at a barrier crossed minutes after the land — but a
/// branch landed by hand some other way, or a trunk reset, leaves a member
/// this cannot place, and [`Landings::files`] answers `None` for it rather than
/// an empty list. **The two must not be confused by the caller**: an empty list
/// means the member changed nothing, and `None` means nobody knows what it
/// changed. Reporting the second as the first is a clean bill of health nothing
/// checked, which is the `batch`'s absence-as-evidence all over again.
pub struct Landings {
    /// The trunk's values, newest first, each with the reflog's own account of
    /// how the trunk came to hold it.
    values: Vec<(String, String)>,
}

impl Landings {
    pub fn read(repo: &Path, trunk_branch: &str) -> Landings {
        let values = git(repo, &["reflog", "show", "--format=%H %gs", trunk_branch])
            .map(|s| {
                s.lines()
                    .filter_map(|l| l.trim().split_once(' '))
                    .map(|(h, why)| (h.to_string(), why.trim().to_string()))
                    .collect()
            })
            .unwrap_or_default();
        Landings { values }
    }

    /// The trunk value each of `branch`'s lands left, newest first: what a
    /// list's last barrier asks is still on the trunk (`wsp-1011`).
    pub fn tips<'a>(&'a self, branch: &str) -> impl Iterator<Item = &'a str> + 'a {
        let named = format!("merge {branch}:");
        self.values.iter().filter(move |(_, why)| why.starts_with(&named)).map(|(tip, _)| tip.as_str())
    }

    /// What `branch` put on the trunk, or `None` where the reflog does not
    /// place it. See the type's docs for why those are two different answers.
    ///
    /// **The name is the whole lookup, and every entry carrying it counts.**
    /// [`land`] fast-forwards the trunk onto the branch and `merge <branch>:`
    /// is what git writes for that, so the name is written down at every land
    /// and is the only key needed. It replaces a hash comparison against the
    /// branch's current tip that was wrong in both of its halves:
    ///
    /// - **A landed branch need not exist.** `wsp despawn` ends a member by
    ///   removing its tree, and [`remove`] then deletes the branch — see the
    ///   type's docs. So the ordinary close of a member's work was answering
    ///   `None`, "nobody knows what it changed", for the one state this report
    ///   was built to survive.
    /// - **A member lands more than once.** Land, review, land again is the
    ///   ordinary shape of a member's work — the live trunk holds `merge
    ///   worklist-011:` three times running — and only the newest entry can
    ///   hold the branch's current tip. One entry is a fraction of what the
    ///   member touched, and an overlap sitting in any earlier land printed as
    ///   `none`: a clean bill of health nothing checked, which is the failure
    ///   this whole type exists to refuse.
    ///
    /// The hash was never the key, but dropping it is not merely a widening —
    /// matching on it *invents* evidence. A branch `wsp checkout` cut at the
    /// trunk tip sits on a trunk value it did not put there, so the tip alone
    /// hands it the diff of whatever really landed at that point: driven on
    /// 2026-08-19 against five spawned agents with nothing committed, all five
    /// came back as having touched a file none of them had opened. A branch
    /// that reached the trunk some other way names nothing and answers `None`,
    /// which is what this type already promises for a trunk that was reset or
    /// a land done by hand.
    ///
    /// The union is a **set**: a file touched by two lands of one member is
    /// one file, and listing it twice would have that member overlapping
    /// itself. And a land whose base is off the bottom of the reflog takes the
    /// whole answer to `None` rather than reporting the lands above it — a
    /// partial account of what a member touched is a partial `none`, which is
    /// the one confusion this type is here to keep out.
    ///
    /// The commit is the **newest** entry's trunk value — the tip this branch
    /// last left the trunk at, full hash because the durable copy is read
    /// months later and a short one is a guess about what else the repository
    /// will grow. It was added for [`crate::model::Group::landed`], which
    /// writes the association between member and commits down before the sweep
    /// deletes the only other place it lived.
    pub fn placed(&self, repo: &Path, branch: &str) -> Option<Placed> {
        let named = format!("merge {branch}:");
        let mut out: BTreeSet<String> = BTreeSet::new();
        let mut commit = String::new();
        for (at, (tip, _)) in
            self.values.iter().enumerate().filter(|(_, (_, why))| why.starts_with(&named))
        {
            if commit.is_empty() {
                commit = tip.clone();
            }
            let (base, _) = self.values.get(at + 1)?;
            let diff = git(repo, &["diff", "--name-only", base, tip])?;
            out.extend(diff.lines().map(|l| l.trim().to_string()).filter(|l| !l.is_empty()));
        }
        (!commit.is_empty()).then(|| Placed { commit, files: out.into_iter().collect() })
    }
}

/// What one branch put on the trunk, as [`Landings::placed`] answers it: the
/// merge commit of its newest land, and every file across all of its lands.
pub struct Placed {
    pub commit: String,
    pub files: Vec<String>,
}

/// Serialise the moment two worktrees meet.
///
/// Everything else here is isolated by construction and needs no lock; landing
/// is the one act that writes a ref two agents both want, and it takes about a
/// second. So the judgement is the opposite of [`crate::store::Store::locked`],
/// which gives up after two seconds and carries on: a lost store update is
/// recoverable and a `wsp claim` that never returns is not, but a *half* land —
/// rebased onto a trunk that moved underneath, or fast-forwarded to a branch
/// that is being rewritten — is neither. So this waits longer and then refuses,
/// rather than proceeding without it.
fn landing<T>(store: &Store, f: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    use std::time::{Duration, Instant};
    const PATIENCE: Duration = Duration::from_secs(90);
    // Longer than any land takes and shorter than a person's attention: a
    // process killed mid-land leaves this behind, and nobody is going to think
    // to look for it.
    const STALE: Duration = Duration::from_secs(300);

    let _ = std::fs::create_dir_all(&store.state);
    let path = store.state.join("landing.lock");
    let start = Instant::now();
    loop {
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(_) => break,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                let held = std::fs::metadata(&path)
                    .and_then(|m| m.modified())
                    .map(|t| t.elapsed().unwrap_or_default())
                    .unwrap_or_default();
                if held > STALE {
                    let _ = std::fs::remove_file(&path);
                    continue;
                }
                if start.elapsed() > PATIENCE {
                    return Err(format!(
                        "another agent has been landing for {}s — {} is the lock",
                        held.as_secs(),
                        util::contract(&path)
                    ));
                }
                std::thread::sleep(Duration::from_millis(200));
            }
            Err(e) => return Err(format!("cannot take the landing lock: {e}")),
        }
    }
    let out = f();
    let _ = std::fs::remove_file(&path);
    out
}

/// The task whose tree this is: named on the command line, or the one this pane
/// holds. A pane holding nothing gets told so rather than given a tree named
/// after nothing.
fn task_of(store: &Store, args: &Args) -> Result<String, String> {
    if let Some(id) = args.rest.first() {
        return Ok(id.clone());
    }
    match (engine().held)(store) {
        Some(id) => Ok(id),
        None => Err("no task in hand — `wsp claim <id>` first, or name one".into()),
    }
}

/// Everything both verbs need to know about where they are.
struct Where {
    repo: PathBuf,
    trunk: PathBuf,
    branch: String,
    task: String,
    dir: PathBuf,
    /// Every trunk a tree for this task was looked for under, in the order
    /// tried. Carried on the answer rather than dropped because the message it
    /// is wanted for is the one printed when the search found nothing.
    looked: Vec<PathBuf>,
}

impl Where {
    /// Where wsp looked, as a reader wants to read it.
    fn searched(&self) -> String {
        self.looked.iter().map(|t| util::contract(t)).collect::<Vec<_>>().join(" or ")
    }

    /// The branch the work is on: **read off the tree, never assumed to be the
    /// task's name**, and `None` for a tree that is detached or not there yet.
    ///
    /// [`checkout_dir`] resolves the *directory* through a renumbering — a tree
    /// made before the id changed keeps the old name — and the branch in it is
    /// of that old name too. Both verbs here were asking [`ahead`] about
    /// `task`, and `ahead` on a branch that does not exist answers the same
    /// empty list as one that has landed: `land` printed `nothing to land`,
    /// exited 0 and left the work on the branch, and `checkout` dropped the
    /// `ahead N commit(s) to land` line that is how an agent knows to type it.
    /// [`judge`] has read the branch this way since `worklist-002`, calling the
    /// conflation the one thing that predicate is written to avoid; these are
    /// the callers nobody told.
    ///
    /// Asked of git each time rather than resolved in [`pick`], because the
    /// answer changes underneath a `Where`: `checkout` calls [`ensure`], which
    /// is what creates the branch this then reads.
    fn on(&self) -> Option<String> {
        trunk_branch(&self.dir)
    }
}

/// The repositories a tree for `task` could be in, in the order to try them.
///
/// Two facts, and they disagree exactly when it matters. Where the caller is
/// standing is what an agent means: it is inside the tree it is asking about.
/// Where the store says the task's project is worked is what everybody else
/// means, and a governor cleaning up after a lane is never standing in it.
///
/// Deduplicated through [`util::real`], because the overwhelmingly common case
/// is the two agreeing and neither the search nor the "where I looked" message
/// should say the same repository twice.
pub fn candidates(store: &Store, cwd: &Path, task: &str) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    let mut add = |repo: Option<PathBuf>| {
        let Some(repo) = repo else { return };
        let real = util::real(&repo.display().to_string());
        if !out.iter().any(|x| util::real(&x.display().to_string()) == real) {
            out.push(repo);
        }
    };
    add(toplevel(cwd));
    // Every root the project could mean, the one holding the files the task names
    // first — `Index::root_for` — and then the rest, because a project with
    // two roots (`compound-127`'s `compound`) may hold a tree for this task
    // in either, and stopping at the first the way `root_of` used to is the
    // wrong-repository bug this function exists to route around.
    if let Some(t) = store.task(task) {
        if let Some(project) = t.project.as_deref() {
            let index = crate::resolve::Index::new(store.projects());
            let preferred = index.root_for(project, &t.named_paths()).map(|r| util::expand(&r));
            add(preferred.as_deref().and_then(toplevel));
            for r in index.roots_of(project).unwrap_or_default() {
                add(toplevel(&util::expand(&r)));
            }
        }
    }
    // A barrier check's tree (`wsp-230`) is named for the check and not for a
    // task, and lives in the repository its list is run in.
    if let Some((list, _)) = util::parse_subject(task) {
        let index = crate::resolve::Index::new(store.projects());
        add(crate::resolve::list_root(store, &index, list).and_then(|r| toplevel(&util::expand(&r))));
    }
    out
}

/// The first candidate that already holds this task's tree — or, when none
/// does, the first that could hold one.
///
/// The two halves of that sentence are the whole design. Searching every
/// candidate is what stops `--rm` reporting success on its own arithmetic while
/// a tree stands in the next repository along. Falling back to the *first* is
/// what keeps `checkout` making the tree where you are standing, which is the
/// only way to say which repository you meant when a task is worked in two.
///
/// A candidate that is not a usable repository is skipped rather than fatal,
/// and its reason is kept for the case where no candidate works out: a stale
/// project root should not stop a caller who is standing in the right place.
fn pick(repos: Vec<PathBuf>, task: &str) -> Result<Where, String> {
    let mut looked: Vec<PathBuf> = Vec::new();
    let mut fallback: Option<Where> = None;
    let mut refused: Option<String> = None;

    for repo in repos {
        let Some(trunk) = trunk(&repo) else {
            refused.get_or_insert_with(|| {
                format!("cannot find the main working tree of {}", util::contract(&repo))
            });
            continue;
        };
        let Some(branch) = trunk_branch(&trunk) else {
            refused.get_or_insert_with(|| {
                format!("{} is on a detached HEAD — there is no trunk to branch from", util::contract(&trunk))
            });
            continue;
        };
        looked.push(trunk.clone());
        let dir = checkout_dir(&trunk, task);
        let found = dir.join(".git").exists();
        let w = Where { repo, trunk, branch, task: task.to_string(), dir, looked: Vec::new() };
        if found {
            return Ok(Where { looked, ..w });
        }
        fallback.get_or_insert(w);
    }

    match fallback {
        Some(w) => Ok(Where { looked, ..w }),
        None => Err(refused.unwrap_or_else(|| "no repository to look in".to_string())),
    }
}

/// [`pick`] for a caller that is after the row's work (submit, the land, the
/// checks, the verifier): a row worked in two repositories can have a tree in
/// each, and the one that answers is the one whose branch holds work, else the
/// one with uncommitted files. With neither, and with one tree or none, it is
/// [`pick`]'s answer. `checkout` and `--rm` keep [`pick_here`]: they are about
/// where the caller stands.
fn pick_work(repos: Vec<PathBuf>, task: &str) -> Result<Where, String> {
    let mut trees = trees_of(&repos, task);
    if trees.len() > 1 {
        let holds = |w: &Where| w.on().is_some_and(|on| !unlanded(&w.trunk, &w.branch, &on).is_empty());
        if let Some(i) = trees.iter().position(holds).or_else(|| trees.iter().position(|w| dirty(&w.dir))) {
            return Ok(trees.swap_remove(i));
        }
    }
    pick(repos, task)
}

/// The trees that stand for `task`, in the order of the repositories asked.
fn trees_of(repos: &[PathBuf], task: &str) -> Vec<Where> {
    let mut trees: Vec<Where> = Vec::new();
    for repo in repos {
        let Ok(w) = pick(vec![repo.clone()], task) else { continue };
        if w.dir.join(".git").exists() && !trees.iter().any(|t| same_dir(&t.dir, &w.dir)) {
            trees.push(w);
        }
    }
    trees
}

/// The row's trees other than the one its work is taken from ([`pick_work`]).
/// Nothing reads their files for a ready commit or a land, so uncommitted ones
/// are refused by whoever asks ([`land`], submit).
pub fn other_trees(store: &Store, task: &str, cwd: &Path) -> Vec<PathBuf> {
    let repos = candidates(store, cwd, task);
    let trees = trees_of(&repos, task);
    let Ok(w) = pick_work(repos, task) else { return Vec::new() };
    trees.into_iter().filter(|t| !same_dir(&t.dir, &w.dir)).map(|t| t.dir).collect()
}

fn same_dir(a: &Path, b: &Path) -> bool {
    util::real(&a.display().to_string()) == util::real(&b.display().to_string())
}

/// Why `task`'s work cannot be ready or landed as one commit, or `None` when it
/// can. A ready line names one commit, which a verifier reads and lands, so work
/// ahead of the trunk in a second repository, or on a branch no tree stands on,
/// would be left behind with nothing saying so. A row with one repository to be
/// worked in has no second one to hide work from the first, and is not asked.
/// `again` is the verb the refusal says to run next.
fn left_behind(repos: &[PathBuf], task: &str, again: &str) -> Option<String> {
    // The trunk, the branch, how many commits, and whether the row has a tree there.
    let mut held: Vec<(PathBuf, String, usize, bool)> = Vec::new();
    let mut asked: Vec<Where> = Vec::new();
    for repo in repos {
        let Ok(w) = pick(vec![repo.clone()], task) else { continue };
        if !asked.iter().any(|a| same_dir(&a.trunk, &w.trunk)) {
            asked.push(w);
        }
    }
    if asked.len() < 2 {
        return None;
    }
    for w in &asked {
        let tree = w.dir.join(".git").exists();
        let Some(branch) = (if tree { w.on() } else { Some(task.to_string()) }) else { continue };
        let commits = unlanded(&w.trunk, &w.branch, &branch).len();
        if commits > 0 {
            held.push((w.trunk.clone(), branch, commits, tree));
        }
    }
    match held.as_slice() {
        [] | [(.., true)] => None,
        [(trunk, branch, commits, false)] => {
            let repo = util::contract(trunk);
            let dir = util::contract(&checkout_dir(trunk, task));
            Some(format!(
                "branch {branch} in {repo} holds {} and {task} has no tree there, so there is nothing to be ready at or to land\n\
                 wsp: `git -C {repo} worktree add {dir} {branch}`, then `{again}` again",
                n_commits(*commits)
            ))
        }
        many => {
            let each: Vec<String> = many
                .iter()
                .map(|(trunk, branch, commits, _)| format!("{} on {branch} in {}", n_commits(*commits), util::contract(trunk)))
                .collect();
            Some(format!(
                "{task} has work in more than one repository ({}), and a row is ready at one commit that a verifier reads and lands\n\
                 wsp: keep one repository's work on {task}; file the rest as its own row (`wsp add \"…\" --from {task}`) \
                 and rename its branch to that row's id (`git -C <repo> branch -m <branch> <new-id>`), then `{again}` again",
                each.join("; ")
            ))
        }
    }
}

/// The task's checkout when one stands, from the same candidates `discard` reads.
pub fn tree_of(repos: Vec<PathBuf>, task: &str) -> Option<PathBuf> {
    let w = pick(repos, task).ok()?;
    w.dir.join(".git").exists().then_some(w.dir)
}

/// Where the verb's task is worked, `by` [`pick`] or [`pick_work`].
fn locate(store: &Store, args: &Args, by: fn(Vec<PathBuf>, &str) -> Result<Where, String>) -> Result<Where, String> {
    let cwd = std::env::current_dir().map_err(|_| "cannot read the current directory".to_string())?;
    // The task first, because it is what says which repositories to consider.
    let task = task_of(store, args)?;
    let repos = candidates(store, &cwd, &task);
    if repos.is_empty() {
        return Err(format!(
            "{} is not in a git repository, and no project root says where {task} is worked",
            util::contract(&cwd)
        ));
    }
    by(repos, &task)
}

/// Where `checkout` and `--rm` act: [`pick`]'s answer, unless the caller stands
/// in one of the row's own roots, and then that root's tree, made there when
/// none stands (`wsp-1123`). [`pick`] takes a tree anywhere over making one
/// where the caller is, which is right for a governor in a seat elsewhere and
/// wrong for a member of a two-root row whose work is in the root it has gone
/// to: it was handed the first root's tree back and had to `git worktree add`
/// by hand. `--rm` takes the root's tree only when one stands there, so it
/// still finds a tree in the next root along rather than reporting none.
fn pick_here(store: &Store, args: &Args) -> Result<Where, String> {
    let w = locate(store, args, pick)?;
    let cwd = std::env::current_dir().unwrap_or_default();
    let Some(here) = own_root(store, &cwd, &w.task) else { return Ok(w) };
    if same_dir(&here, &w.trunk) {
        return Ok(w);
    }
    let Ok(h) = pick(vec![here], &w.task) else { return Ok(w) };
    if args.has("rm") && !h.dir.join(".git").exists() {
        return Ok(w);
    }
    Ok(Where { looked: w.looked, ..h })
}

/// The trunk of the repository `cwd` is in, when it is one of `task`'s own
/// roots ([`candidates`] read without a caller), and `None` anywhere else.
fn own_root(store: &Store, cwd: &Path, task: &str) -> Option<PathBuf> {
    let here = trunk(&toplevel(cwd)?)?;
    candidates(store, Path::new("/"), task).iter().filter_map(|r| trunk(r)).find(|t| same_dir(t, &here))
}

/// What this module asks of the run engine above it, which installs the answers at
/// startup ([`install_engine`]): the trees do not name the engine.
pub struct Engine {
    /// The trees a running list's passed groups left to clear (`worklist::passed_by_running`).
    pub passed: fn(&Store) -> std::collections::BTreeSet<String>,
    /// After a status verb: start the steps this may have made due (`cycle::poke_task`).
    pub poke_task: fn(&Store, &str, &str),
    /// Whether a running list's group holds the row to a run of its own (`Running::of`'s `run`).
    pub runs: fn(&Store, &str) -> bool,
    /// After a land: what a member reviewed before it landed is owed (`check::after_land`).
    pub after_land: fn(&Store, &str),
    /// The checks a rebase onto a moved trunk can have affected, rerun in `dir`
    /// (`check::rerun`): the arguments are the task, the tree, the new head, the old
    /// base, the paths the rebase pulled in and the paths the branch changed.
    pub rerun: fn(&Store, &str, &Path, &str, &str, &[String], &[String]) -> Rerun,
    /// The task this pane holds, when it holds one (`cmd_agent::locate`'s `task`).
    pub held: fn(&Store) -> Option<String>,
    /// Why a land of the row is refused, when it is: another user leased it while
    /// this spoke was offline and the work went to the hub as a side chain
    /// (`hub_journal::refusal`). Asked before any git move.
    pub refused: fn(&Store, &str) -> Option<String>,
}

/// How a rerun after a rebase onto a moved trunk ended.
pub enum Rerun {
    /// The checks it can affect could not be planned: why.
    Unplanned(String),
    /// Planned, and none of it affected.
    Nothing,
    /// The tree lock could not be taken: why.
    NoLock(String),
    /// A step failed: what is owed.
    Failed(String),
    /// Every step passed: their names.
    Ran(Vec<String>),
}

static ENGINE: std::sync::OnceLock<Engine> = std::sync::OnceLock::new();

pub fn install_engine(e: Engine) {
    let _ = ENGINE.set(e);
}

/// The installed answers; before any is installed (a unit test) nothing is passed and nothing is poked.
fn engine() -> &'static Engine {
    static NONE: Engine = Engine { passed: |_| Default::default(), poke_task: |_, _, _| {}, runs: |_, _| false, after_land: |_, _| {}, rerun: |_, _, _, _, _, _, _| Rerun::Nothing, held: |_| None, refused: |_, _| None };
    ENGINE.get().unwrap_or(&NONE)
}

pub fn checkout(store: &Store, args: &Args) -> i32 {
    let p = util::Paint::new();
    // Before `locate`, which wants a task: the sweep is about every tree in the
    // repository and is exactly the command you reach for holding none.
    if args.has("sweep") {
        return swept(store, args);
    }
    let w = match pick_here(store, args) {
        Ok(w) => w,
        Err(e) => {
            eprintln!("wsp: {e}");
            return 2;
        }
    };

    if args.has("rm") {
        let here = std::env::current_dir().unwrap_or_default();
        if here.starts_with(&w.dir) {
            eprintln!("wsp: you are standing in {} — cd out of it first", util::contract(&w.dir));
            return 2;
        }
        // Uncommitted work is the one thing removing a tree destroys for good:
        // the branch carries every commit back when the task is picked up
        // again, and carries nothing that was never committed. This mattered
        // less when `land` did the removing, because `land` refused to run on a
        // dirty tree at all; now that `--rm` is the only way a tree goes, the
        // refusal has to live here.
        if dirty(&w.dir) && !args.has("force") {
            eprintln!(
                "wsp: {} has uncommitted work — commit it, or `--force` to lose it",
                util::contract(&w.dir)
            );
            return 2;
        }
        // After both refusals and not before them, so `-n` answers the question
        // that was asked: what `--rm` would do here *is* refuse, on a tree with
        // uncommitted work in it or one somebody is standing in, and a dry run
        // that reported a removal those would have stopped would be lying in
        // the one direction that costs work.
        let dry = args.has("dry-run");
        let r = match dry {
            true => foresee(&w.repo, &w.dir, &w.branch),
            false => remove(&w.repo, &w.dir),
        };
        if args.json() {
            println!(
                "{}",
                json!({
                    "removed": r.existed,
                    "branch_kept": r.kept.is_some(),
                    "branch": r.kept,
                    "path": util::contract(&w.dir),
                    "looked": w.looked.iter().map(|t| util::contract(t)).collect::<Vec<_>>(),
                    "dry_run": dry,
                })
            );
        } else if !r.existed {
            // Two lines for the answer nobody acts on, because the one line it
            // used to be read as "there was nothing to do" and the reader had
            // no reason to look again. Naming the repositories searched turns
            // it into a fact somebody can check, and the hint points at the one
            // place that knows about a tree wsp does not: git itself.
            println!("no tree for {} under {}", w.task, w.searched());
            println!(
                "{}",
                p.dim("nothing removed — if it was worked in another repository, `git worktree list` there names it")
            );
        } else {
            // The sweep's words, and deliberately the same ones: `--sweep -n`
            // and `--rm -n` are the two halves of one question and reading
            // differently would be two answers to it.
            println!("{} {}", if dry { "would remove" } else { "removed" }, util::contract(&w.dir));
            if let Some(branch) = &r.kept {
                let verb = if dry { "would be kept" } else { "kept" };
                println!("{}", p.yellow(&format!("branch {branch} {verb} — it has commits the trunk has not")));
            }
        }
        return 0;
    }

    // Before `head` is read, so it names the commit the tree is cut from. A dry
    // run fetches nothing.
    if !args.has("dry-run") {
        freshen(store, &w.trunk, &w.branch, &w.task, &w.dir);
    }
    let head = git(&w.trunk, &["rev-parse", "--short", &w.branch]).map(|s| s.trim().to_string()).unwrap_or_default();

    // `-n` on the branch that *makes* a tree, which is here because the flag is
    // read per verb and not per branch. `wsp checkout` says `-n` in the help on
    // the sweep's line, so a caller who typed it on this line was told by the
    // help that the word was real and would have had it silently ignored —
    // the same defect as `--rm`, one branch along, and invisible to
    // `unknown_flags` for exactly that reason.
    //
    // Worth having on its own account, not only for consistency: what it prints
    // is whether there is already a tree, which branch the work would be on,
    // and whether an earlier id of this task is holding commits — the three
    // things an agent arriving at a task wants before it starts editing, and
    // all three are reads.
    if args.has("dry-run") {
        let exists = w.dir.join(".git").exists();
        let on = w.on();
        let commits = on.as_deref().map(|b| ahead(&w.repo, &w.branch, b)).unwrap_or_default();
        // Only for a tree that is not there: [`ensure`] looks for a former id's
        // branch only on the arm that creates, and a dry run that reported one
        // the real run would not is a difference between the two.
        let former = if exists { None } else { orphan(&w.repo, &w.branch, &w.task) };
        if args.json() {
            println!(
                "{}",
                json!({
                    "task": w.task,
                    "path": util::contract(&w.dir),
                    "branch": on,
                    "from": w.branch,
                    "new": !exists,
                    "ahead": commits.len(),
                    "former": former.as_ref().map(|o| json!({ "branch": o.branch, "commits": o.commits })),
                    "dry_run": true,
                })
            );
            return 0;
        }
        println!(
            "{} {}{}",
            p.dim("tree"),
            util::contract(&w.dir),
            match exists {
                true => p.dim("  already made"),
                false => p.dim(&format!("  would be made, from {} {head}", w.branch)),
            }
        );
        if !commits.is_empty() {
            println!("{} {}", p.dim("ahead"), p.bold(&format!("{} commit(s) to land", commits.len())));
        }
        if let Some(o) = &former {
            println!(
                "{} {}",
                p.dim("former"),
                p.yellow(&format!("{} holds {} that {} has not — the tree would not be on it", o.branch, n_commits(o.commits), w.branch))
            );
        }
        println!("{}", p.dim("nothing made — drop -n to make it"));
        return 0;
    }

    let made = match ensure(&w.repo, &w.dir, &w.task, &w.branch) {
        Ok(m) => m,
        Err(e) => {
            eprintln!("wsp: {e}");
            return 1;
        }
    };
    let fresh = made.fresh;
    // Cut from the trunk, so warmed from the trunk checkout (wsp-355).
    if fresh {
        if let Some(trunk) = trunk(&w.repo) {
            for line in crate::warm::clone_from(&trunk, &w.dir) {
                eprintln!("wsp: {line}");
            }
        }
    }
    // After [`ensure`], so a tree it has just made names its own new branch.
    let on = w.on();
    let commits = on.as_deref().map(|b| ahead(&w.repo, &w.branch, b)).unwrap_or_default();
    // The row's trees in its other roots: a ready line names one commit, so
    // work in two of them is refused at submit (`left_behind`), and the
    // caller is told here that the other stands.
    let cwd = std::env::current_dir().unwrap_or_default();
    let others: Vec<PathBuf> = trees_of(&candidates(store, &cwd, &w.task), &w.task)
        .into_iter()
        .filter(|t| !same_dir(&t.dir, &w.dir))
        .map(|t| t.dir)
        .collect();

    if args.json() {
        println!(
            "{}",
            json!({
                "task": w.task,
                "path": util::contract(&w.dir),
                "branch": on,
                "from": w.branch,
                "new": fresh,
                "ahead": commits.len(),
                "former": made.orphan.as_ref().map(|o| json!({ "branch": o.branch, "commits": o.commits })),
                "others": others.iter().map(|d| util::contract(d)).collect::<Vec<_>>(),
            })
        );
        return 0;
    }

    println!(
        "{} {}{}",
        p.dim("tree"),
        util::contract(&w.dir),
        if fresh { p.dim(&format!("  new, from {} {head}", w.branch)) } else { String::new() }
    );
    for d in &others {
        println!("{} {}", p.dim("also"), p.dim(&format!("{} — a ready line names one commit, so keep the work in one of them", util::contract(d))));
    }
    if !commits.is_empty() {
        println!("{} {}", p.dim("ahead"), p.bold(&format!("{} commit(s) to land", commits.len())));
    }
    // Named and not taken — see [`orphan`]. Two lines because they are two
    // different things: the first is a fact the reader did not have, the second
    // is the one command that acts on it, and printing the command in the same
    // breath as the fact is what makes this a visible choice rather than a
    // warning. `--rm` already names the branch it keeps when a tree goes; this
    // is the other end of that gap, at the moment the task is picked up again,
    // which is the only moment somebody is guaranteed to be looking.
    if let Some(o) = &made.orphan {
        println!(
            "{} {}",
            p.dim("former"),
            p.yellow(&format!("{} holds {} that {} has not — this tree is not on it", o.branch, n_commits(o.commits), w.branch))
        );
        println!(
            "       {}",
            p.dim(&format!("the id this task had before it was renumbered — `git merge {}` in the tree above takes it", o.branch))
        );
    }
    println!("{} {}", p.dim("cd"), util::contract(&w.dir));
    0
}

/// `wsp checkout --sweep` — the trees nobody ran `--rm` on.
///
/// The repository the caller is standing in, rather than every declared project
/// root: this removes directories, and the blast radius of a command that does
/// that should be the tree you can see. `wsp doctor` is the half that looks
/// everywhere and only reports.
///
/// `-n` prints the same list and touches nothing, which is what makes the first
/// run of a removing command something a person can bring themselves to type.
fn swept(store: &Store, args: &Args) -> i32 {
    let p = util::Paint::new();
    let dry = args.has("dry-run");
    // `--all-roots` (`wsp-548`): every repository any project names, so the
    // trees of rows whose project has two roots go from wherever it is typed,
    // and a sweep outside the repository is not refused for being outside it.
    let repos = match args.has("all-roots") {
        true => crate::check_tree::repos(store),
        false => {
            let Ok(cwd) = std::env::current_dir() else {
                eprintln!("wsp: cannot read the current directory");
                return 2;
            };
            let Some(repo) = toplevel(&cwd) else {
                eprintln!("wsp: {} is not in a git repository", util::contract(&cwd));
                return 2;
            };
            vec![repo]
        }
    };
    let all = args.has("all-roots");
    let closed = finished(store);
    // The same evidence the barrier stands on, asked of the store here rather
    // than recomputed: a tree whose group a running worklist has passed is one
    // this command can now clear, and `--sweep` finding it where `wsp worklist
    // go` has not been run is how the trees that accumulated before any of this
    // existed finally go. Free when nothing is running, which is most of the
    // time — see [`crate::worklist::passed_by_running`].
    let passed = (engine().passed)(store);
    let occupied = Occupied::now(store);
    let whose = naming(store);
    let mut seen = BTreeSet::new();
    for repo in repos {
        let Some(trunk) = trunk(&repo) else {
            eprintln!("wsp: cannot find the main working tree of {}", util::contract(&repo));
            if all {
                continue;
            }
            return 2;
        };
        if !seen.insert(util::real(&trunk.display().to_string())) {
            continue;
        }
        let busy = |task: &str| -> Option<String> { occupied.of(task, &checkout_dir(&trunk, task)) };
        let out = sweep(&repo, &closed, &|t| passed.contains(t), &whose, &busy, dry);
        report(&p, args, &trunk, &out, dry, all);
    }
    0
}

/// One repository's sweep, said: a line each, or one json object. With
/// `--all-roots` each repository is headed by its path, and one that had
/// nothing says nothing.
fn report(p: &util::Paint, args: &Args, trunk: &Path, out: &Swept, dry: bool, all: bool) {
    if args.json() {
        println!(
            "{}",
            json!({
                "repo": util::contract(trunk),
                "removed": out.removed,
                "branches_kept": out.branches,
                "branches_pruned": out.pruned,
                "stranded": out.stranded.iter().map(|s| json!({
                    "branch": s.branch,
                    "commits": s.commits,
                    "now": match &s.whose { Whose::Former(now) => Some(now), _ => None },
                })).collect::<Vec<_>>(),
                "kept": out.kept.iter().map(|(t, w)| json!({"task": t, "why": w})).collect::<Vec<_>>(),
                "dry_run": dry,
            })
        );
        return;
    }
    let nothing = out.removed.is_empty() && out.kept.is_empty() && out.pruned.is_empty() && out.stranded.is_empty();
    if all && nothing {
        return;
    }
    if all {
        println!("{}", p.bold(&util::contract(trunk)));
    }
    for task in &out.removed {
        let path = util::contract(&checkout_dir(trunk, task));
        println!("{} {path}", if dry { p.dim("would remove") } else { p.dim("removed") });
    }
    for task in &out.branches {
        println!("{}", p.yellow(&format!("branch {task} kept — it has commits the trunk has not")));
    }
    // Dim, and one line however many there are: a name whose commits are all on
    // the trunk is the least interesting thing this command does, and the seven
    // that had collected here would otherwise be seven lines of nothing.
    if !out.pruned.is_empty() {
        println!(
            "{}",
            p.dim(&format!(
                "{} {} whose tree had gone and whose work is on the trunk: {}",
                if dry { "would take" } else { "took" },
                n_branches(out.pruned.len()),
                out.pruned.join(", ")
            ))
        );
    }
    for s in &out.stranded {
        println!("{}", p.yellow(&stranded_line(s)));
    }
    if nothing {
        println!("{}", p.dim("no tree or branch here belongs to a finished task"));
    }
}

/// `n branches`, singular at one — [`n_commits`]'s neighbour and there for the
/// same reason: `doctor` and `--sweep` count the same refs and say so with the
/// same words.
pub fn n_branches(n: usize) -> String {
    match n {
        1 => "1 branch".to_string(),
        n => format!("{n} branches"),
    }
}

/// A branch holding work with no tree to find it from, in one sentence.
///
/// Written once and printed by both callers, because `--sweep` naming a branch
/// as litter-that-is-not and `doctor` reporting the same branch have to be
/// saying the same thing — the disagreement between a report and a removal is
/// how eighteen worktrees came to be sitting in one repository with nobody able
/// to say which were safe to take.
///
/// The two halves are the two readings of [`Whose`], and only one of them is
/// urgent: a branch still under its own task's name is one `wsp checkout` away,
/// and a former id is not reachable through wsp at all — so that one names the
/// git command, which is the only thing that gets the work back.
pub fn stranded_line(s: &Stray) -> String {
    let held = format!("branch {} holds {} and has no tree", s.branch, n_commits(s.commits));
    match &s.whose {
        // A piece's branch (`pieces`, *Batches and trees*) is named by its id.
        Whose::Task if tree_row(&s.branch) != s.branch && !s.branch.contains('.') => format!(
            "{held} — a piece of {}; `git worktree add {WORKTREES}/{} {}` stands a tree on it again",
            tree_row(&s.branch),
            s.branch,
            s.branch
        ),
        Whose::Former(now) => format!(
            "{held} — it is {now} now, and `wsp checkout {now}` cuts a fresh branch rather than finding this one; `git switch {}` does",
            s.branch
        ),
        // A leg's branch (`leg_tree`) is not a task `checkout` can name; the
        // row's join merges it, and git can stand a tree on it again.
        _ if s.branch.contains('.') => format!(
            "{held} — a leg of {}; `git worktree add {WORKTREES}/{} {}` stands a tree on it again",
            crate::util::row_of(&s.branch),
            s.branch,
            s.branch
        ),
        _ => format!("{held} — `wsp checkout {}` builds it again", s.branch),
    }
}

/// The row a tree or branch name belongs to: a leg's `<row>.<leg>` and a piece's
/// `<row>-<n>` (`docs/pieces.md`, *Ids*) are both the row's, never an orphan.
/// Shape only, as [`crate::util::row_of`] is: the caller asks the store whether
/// the row it gets back is one.
fn tree_row(name: &str) -> &str {
    let name = crate::util::row_of(name);
    crate::store::split_piece_id(name).map_or(name, |(row, _)| row)
}

/// Whether the store considers a task finished — done, or archived out of the
/// store entirely.
///
/// One definition, because `doctor` reporting a tree as litter and the sweep
/// removing it have to be answering the same question. Archived counts: the
/// task file has moved to `archive/tasks/`, so a tree named after it would
/// otherwise be invisible to both — a leak that grows precisely with how long
/// the arrangement has been running.
///
/// An id the store has never heard of is *not* finished. That is the answer
/// that keeps a store pointed somewhere else — `WSP_HOME` in a sandbox, a fresh
/// checkout with no store at all — from reading as a repository full of litter.
pub fn finished(store: &Store) -> impl Fn(&str) -> bool {
    let tasks = store.tasks();
    let archived = store.archived_ids();
    move |id: &str| {
        // A leg's tree is named `<task>.<leg>` and is finished when its row is.
        let id = tree_row(id);
        tasks
            .iter()
            .find(|t| t.id == id)
            .map(|t| !t.status().is_open())
            .unwrap_or_else(|| archived.iter().any(|a| a == id))
    }
}

/// What the store makes of a branch name, read once and asked of many.
///
/// [`finished`]'s counterpart for [`strays`], and the same shape: read the
/// store once here, ask a closure many times there. It answers with the
/// *current* id for a former one rather than with a boolean, because that is
/// the id the reader knows the work by and the one they have to be told is no
/// longer the way back to it.
///
/// An id the store has never heard of is [`Whose::Stranger`] — the same answer
/// [`finished`] gives for the same reason, and here it carries more weight: it
/// is what keeps a sweep run against a store pointed somewhere else from
/// reading every branch in the repository as litter.
pub fn naming(store: &Store) -> impl Fn(&str) -> crate::cmd_checkout::Whose {
    let known: BTreeSet<String> =
        store.tasks().into_iter().map(|t| t.id).chain(store.archived_ids()).collect();
    let renamed = store.renamed_ids();
    move |branch: &str| {
        // `<task>.<leg>` is a leg's branch (`leg_tree`), and the row's.
        let branch = tree_row(branch);
        if known.contains(branch) {
            return Whose::Task;
        }
        // One hop and not a walk: [`Store::rename_tasks`] collapses chains as
        // it writes, so no entry's value is another entry's key and an id
        // renamed twice already points at where it ended up.
        match renamed.get(branch).filter(|now| known.contains(*now)) {
            Some(now) => Whose::Former(now.clone()),
            None => Whose::Stranger,
        }
    }
}

/// What a task's work is still holding: an uncommitted tree, and commits the
/// trunk has not got. Empty when there is nothing to say.
///
/// Through the same [`candidates`] → [`pick`] resolution `land` uses, and
/// deliberately so: the point of the lines this returns is that they name the
/// state `wsp land` is about to be typed against, so they have to be about the
/// tree and branch `land` would act on — including through a renumbering,
/// which is why the branch comes off [`Where::on`] rather than off the id.
///
/// **Empty is a real answer and the commonest correct one.** A branch level
/// with the trunk is landed work *and* a branch cut at the trunk tip and never
/// committed to, and a task with no tree is work that landed and was swept
/// *or* work nothing ever ran for. None of those is worth a line, and
/// [`crate::cmd_task::review`] prints one per line it gets — a verb that said
/// "nothing committed" to every row that correctly had nothing to commit would
/// be teaching its readers to stop reading it.
///
/// `by_a_run` and `ready` are the engine's answers (a verifier lands the row;
/// the commit its newest ready line names), asked by the caller.
pub fn outstanding(store: &Store, task: &str, by_a_run: bool, ready: Option<String>) -> Vec<String> {
    let Ok(cwd) = std::env::current_dir() else { return Vec::new() };
    match pick_work(candidates(store, &cwd, task), task) {
        Ok(w) => holding(&w, by_a_run, ready.as_deref()),
        // Nothing to say and nothing wrong: a task whose project has no root
        // and whose caller is standing outside a repository is most of what
        // `wsp` is run against.
        Err(_) => Vec::new(),
    }
}

/// The half of [`outstanding`] that is only git, so it can be asked of a real
/// repository without a store or a working directory in the way.
fn holding(w: &Where, by_a_run: bool, ready: Option<&str>) -> Vec<String> {
    if !w.dir.join(".git").exists() {
        return Vec::new();
    }
    let mut out = Vec::new();
    if dirty(&w.dir) {
        out.push(format!("uncommitted work in {} — `wsp commit-help` first", util::contract(&w.dir)));
    }
    if let Some(branch) = w.on() {
        match unlanded(&w.trunk, &w.branch, &branch).len() {
            0 => {}
            n => out.push(match (by_a_run, ready) {
                (true, Some(sha)) => format!("{} not on {} — ready at {}; a verifier lands it", n_commits(n), w.branch, &sha[..sha.len().min(10)]),
                (true, None) => format!("{} not on {} — `wsp submit` marks it ready; a verifier lands it", n_commits(n), w.branch),
                _ => format!("{} not on {} — `wsp land {}`?", n_commits(n), w.branch, w.task),
            }),
        }
    }
    out
}

/// What `wsp review` records for a member of a run: the commit its clean tree is
/// at and the branch, when that branch is ahead of the trunk. `Ok(None)` for no
/// repository or nothing ahead (design-only rows, rows that landed themselves);
/// `Err` for a tree holding uncommitted work, naming it, and for work no one
/// commit stands for ([`left_behind`]).
pub fn ready_at(store: &Store, task: &str) -> Result<Option<(String, String)>, String> {
    let Ok(cwd) = std::env::current_dir() else { return Ok(None) };
    ready_from(store, task, &cwd)
}

/// [`ready_at`] for a caller that is not standing in the row's tree: the run,
/// which finds the tree wsp made for the row as [`member_tree`] does.
pub fn ready_from(store: &Store, task: &str, cwd: &Path) -> Result<Option<(String, String)>, String> {
    let repos = candidates(store, cwd, task);
    if let Some(why) = left_behind(&repos, task, "wsp submit") {
        return Err(why);
    }
    let trees = trees_of(&repos, task);
    let Ok(w) = pick_work(repos, task) else { return Ok(None) };
    if !w.dir.join(".git").exists() {
        return Ok(None);
    }
    let Some(branch) = w.on() else { return Ok(None) };
    if ahead(&w.trunk, &w.branch, &branch).is_empty() {
        return Ok(None);
    }
    if dirty(&w.dir) {
        if let Some(said) = check_wrote_said(&w.dir) {
            return Err(format!("{} is not clean, so there is no commit to be ready at{said}", util::contract(&w.dir)));
        }
        return Err(format!(
            "{} has uncommitted work — commit it (`wsp commit-help`), then `wsp submit` again: a verifier reads the tree at the commit you are ready at",
            util::contract(&w.dir)
        ));
    }
    if let Some(why) = loose_in_other_trees(store, task, &trees, &w.dir) {
        return Err(why);
    }
    Ok(git(&w.dir, &["rev-parse", "HEAD"]).map(|sha| (sha.trim().to_string(), branch)))
}

/// What is uncommitted in a row's tree other than `work`, the one its ready
/// commit is taken from, said by tree and file (`wsp-1124`): nothing a verifier
/// reads or a land moves holds it, so a ready line over it would pass it by.
/// The project's `## Artefacts` are left out, as `wsp submit` leaves them.
fn loose_in_other_trees(store: &Store, task: &str, trees: &[Where], work: &Path) -> Option<String> {
    let globs = store.find_task(task).and_then(|t| t.project).map(|p| artefact_globs(store, &p)).unwrap_or_default();
    trees.iter().filter(|t| !same_dir(&t.dir, work)).find_map(|t| {
        let files: Vec<String> = dirty_files(&t.dir)
            .into_iter()
            .map(|(_, path)| path)
            .filter(|path| !globs.iter().any(|g| util::captures(g, path).is_some()))
            .collect();
        (!files.is_empty()).then(|| {
            format!(
                "{} has uncommitted work ({}), and {task} is ready at a commit in {}, which does not hold it — \
                 commit it (`wsp commit-help`) or revert it, then `wsp submit` again",
                util::contract(&t.dir),
                files.join(", "),
                util::contract(work)
            )
        })
    })
}

/// The project's `## Artefacts`: one glob per line (a `- ` bullet is allowed),
/// `#` comments and blank lines skipped, and a ` — why` after the glob is its
/// note (docs/exit-packet.md §4's shape). An absent or empty section is none:
/// nothing is restored for the member.
pub fn artefact_globs(store: &Store, project: &str) -> Vec<String> {
    store.project(project).and_then(|p| p.section("Artefacts")).map(|s| globs_in(&s)).unwrap_or_default()
}

/// The lines of a project section that lists one glob or command per line.
pub fn globs_in(text: &str) -> Vec<String> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(|l| l.strip_prefix("- ").or_else(|| l.strip_prefix("* ")).unwrap_or(l))
        .map(|l| l.split_once(" — ").map_or(l, |(g, _)| g).trim().trim_matches('`').to_string())
        .filter(|l| !l.is_empty())
        .collect()
}

/// What preparing a ready member's tree for its verifier found.
pub enum Prepared {
    /// No tree for the task, or the branch already sits on the trunk's tip.
    Unchanged,
    /// The branch was rebased onto the trunk; the member is ready at this commit now.
    Rebased { head: String, branch: String },
    /// The tree cannot be rebased: what to send the member back with.
    Refused(String),
}

/// The tree wsp made for `task`, when it is there.
pub fn member_tree(store: &Store, task: &str) -> Option<PathBuf> {
    let repos = candidates(store, Path::new("/"), task);
    let w = pick_work(repos, task).ok()?;
    w.dir.join(".git").exists().then_some(w.dir)
}

/// Before a pass opens on a ready member: its branch rebased onto the trunk in
/// its own tree, which has the warm `target/`. Idempotent — a branch already on
/// the trunk's tip is left alone and costs one `merge-base` call. A conflict is
/// aborted so the tree is as the member left it.
pub fn rebase_ready(store: &Store, task: &str) -> Prepared {
    let repos = candidates(store, Path::new("/"), task);
    if let Some(why) = left_behind(&repos, task, "wsp submit") {
        return Prepared::Refused(format!("wsp: {why}"));
    }
    let Ok(w) = pick_work(repos, task) else { return Prepared::Unchanged };
    if !w.dir.join(".git").exists() {
        return Prepared::Unchanged;
    }
    let Some(branch) = w.on() else { return Prepared::Unchanged };
    let tree = util::contract(&w.dir);
    if dirty(&w.dir) {
        if let Some(said) = check_wrote_said(&w.dir) {
            return Prepared::Refused(format!("wsp: {tree} is not clean, so the rebase onto {} could not be made{said}", w.branch));
        }
        return Prepared::Refused(format!(
            "wsp: {tree} has uncommitted work, so the rebase onto {} could not be made — commit it (`wsp commit-help`), then `wsp submit` again",
            w.branch
        ));
    }
    // Nothing of its own to rebase: a row whose work is in another repository
    // is ready at that commit, and moving this tree would name the trunk's.
    if git_ok(&w.dir, &["merge-base", "--is-ancestor", &w.branch, "HEAD"]).is_ok()
        || ahead(&w.dir, &w.branch, "HEAD").is_empty()
    {
        return Prepared::Unchanged;
    }
    if let Some(said) = merge_refusal(&w.dir, &w.branch, &[&w.task, &branch], "wsp submit") {
        return Prepared::Refused(format!("wsp: {said}"));
    }
    if let Err(e) = rebase_onto(&w.dir, &w.branch) {
        let said = abort_rebase(&w.dir, &w.branch, &e);
        return Prepared::Refused(format!("wsp: {said}\nresolve it in {tree}, then `wsp submit` again"));
    }
    match git(&w.dir, &["rev-parse", "HEAD"]) {
        Some(head) => Prepared::Rebased { head: head.trim().to_string(), branch },
        None => Prepared::Unchanged,
    }
}

/// What sends back a branch holding a merge to keep ([`brings_history`]) once
/// `onto` has moved past it, or `None` for any other branch and for one that
/// already contains `onto`. `git rebase` replays a merge's commits one by one
/// and drops the merge, so such a branch is never rebased: its author merges
/// `onto` in, and the land is then a fast-forward. `again` is the verb that
/// follows.
fn merge_refusal(dir: &Path, onto: &str, row: &[&str], again: &str) -> Option<String> {
    if git_ok(dir, &["merge-base", "--is-ancestor", onto, "HEAD"]).is_ok() {
        return None;
    }
    if !brings_history(dir, onto, row) {
        return None;
    }
    Some(format!(
        "{onto} moved past this branch, which holds a merge commit, so it was not rebased: a rebase drops the merge\n\
         wsp: in {}: `git merge {onto}`, resolve what conflicts, commit, then `{again}` again. Do not run `git rebase {onto}`",
        util::contract(dir)
    ))
}

/// Whether the branch holds a merge past `onto` that brings in other history,
/// which a rebase would lose. The merges that join `row`'s own leg and piece
/// branches back are not ones: a branch holding only those is a linear one to
/// every land, and rebased as one.
fn brings_history(dir: &Path, onto: &str, row: &[&str]) -> bool {
    git(dir, &["log", "--merges", "--format=%s", &format!("{onto}..HEAD")])
        .is_some_and(|merges| !merges.lines().all(|subject| joins_own(subject, row)))
}

/// Whether a merge commit's subject says it joined a leg or a piece of the row
/// into it ([`own_part`]). Read off the subject git writes, since the joined
/// branch is deleted once it is merged.
fn joins_own(subject: &str, row: &[&str]) -> bool {
    subject.strip_prefix("Merge branch '").and_then(|s| s.split('\'').next()).is_some_and(|b| own_part(b, row))
}

/// Whether `branch` is a leg (`<row>.<leg>`) or a piece (`<row>-<n>`) of the row.
/// `row` is every name the row goes by: its id, and its branch where a
/// renumbering left them apart.
fn own_part(branch: &str, row: &[&str]) -> bool {
    row.iter().any(|row| {
        let Some(rest) = branch.strip_prefix(row) else { return false };
        rest.strip_prefix('.').is_some_and(|leg| !leg.is_empty())
            || rest.strip_prefix('-').is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
    })
}

/// How many times a rebase is tried when git refuses it for a lock held by
/// something else for a moment (`wsp-571`).
const REBASE_TRIES: u32 = 8;

/// Whether git's refusal is a lock another process held for a moment — an
/// `index.lock` a status or a commit in the same tree was inside of — and not
/// a conflict: the same rebase, a moment later, is likely to apply.
fn transient_lock(why: &str) -> bool {
    why.contains("index.lock") || (why.contains("Unable to create") && why.contains(".lock"))
}

/// Whether a rebase is stopped in `dir`, whatever stopped it.
fn rebase_in_progress(dir: &Path) -> bool {
    ["rebase-merge", "rebase-apply"].iter().any(|d| {
        git(dir, &["rev-parse", "--git-path", d]).is_some_and(|p| {
            let p = PathBuf::from(p.trim());
            (if p.is_absolute() { p } else { dir.join(p) }).exists()
        })
    })
}

/// git's refusal with the files the rebase stopped on added: git says them on
/// stdout, which `git_ok` does not return, so they are read from the index
/// while the stopped rebase is still there (before any abort).
fn with_conflicts(dir: &Path, why: String) -> String {
    let files = conflicted(dir);
    if files.is_empty() {
        why
    } else {
        format!("{why}\nconflicting files: {}", files.join(", "))
    }
}

/// `git rebase <onto>` in `dir`, retried when the refusal is a transient lock
/// (`wsp-571`): a rebase that git stopped on `index.lock` can leave its
/// `rebase-merge` directory behind, and the next try then fails on *that*
/// ("It seems that there is already a rebase-merge directory"), so each retry
/// first puts such a stop back with `rebase --abort`. A conflict is returned
/// at once, as git said it, with the rebase left stopped for the caller.
fn rebase_onto(dir: &Path, onto: &str) -> Result<(), String> {
    // A stop wsp's own earlier rebase left (an interrupted run, a restarted
    // daemon, an abort that met a lock) is put back before the first try, so
    // the member is not sent back for it. A stop with no mark is the member's
    // own, mid-conflict, and is left for git to refuse.
    if rebase_in_progress(dir) && wsp_mark(dir).is_some_and(|m| m.exists()) {
        stop_rebase(dir);
    }
    let mut tries = 0;
    loop {
        tries += 1;
        if !rebase_in_progress(dir) {
            mark_rebase(dir, onto);
        }
        let Err(e) = git_ok(dir, &["rebase", onto]) else {
            unmark_rebase(dir);
            return Ok(());
        };
        // After a first try, a "already a rebase-merge directory" is our own
        // earlier stop that its abort could not clear (the abort met the same
        // lock): not a stranger's rebase, so it is put back and tried again.
        let ours = tries > 1 && stale_stop(&e);
        if tries >= REBASE_TRIES || !(transient_lock(&e) || ours) {
            return Err(with_conflicts(dir, e));
        }
        stop_rebase(dir);
        std::thread::sleep(std::time::Duration::from_millis(150 * u64::from(tries)));
    }
}

/// The file in the git dir that says a stopped rebase there is wsp's own.
fn wsp_mark(dir: &Path) -> Option<PathBuf> {
    let p = PathBuf::from(git(dir, &["rev-parse", "--git-path", "wsp-rebase"])?.trim());
    Some(if p.is_absolute() { p } else { dir.join(p) })
}

/// Records that wsp is starting a rebase onto `onto` from the current head.
fn mark_rebase(dir: &Path, onto: &str) {
    if let Some(m) = wsp_mark(dir) {
        let head = git(dir, &["rev-parse", "HEAD"]).unwrap_or_default();
        let _ = std::fs::write(m, format!("onto {onto}\nhead {}\n", head.trim()));
    }
}

fn unmark_rebase(dir: &Path) {
    if let Some(m) = wsp_mark(dir) {
        let _ = std::fs::remove_file(m);
    }
}

/// Whether git's refusal is that a rebase is already stopped in the tree.
fn stale_stop(why: &str) -> bool {
    why.contains("already a rebase-merge directory") || why.contains("already a rebase-apply directory")
}

/// Puts a stopped rebase in `dir` back until none is left: `rebase --abort`
/// can itself meet the lock that stopped the rebase (`compounding-615`), and
/// a single try that is not looked at left the `rebase-merge` directory behind.
fn stop_rebase(dir: &Path) {
    for n in 1..=REBASE_TRIES {
        if !rebase_in_progress(dir) {
            unmark_rebase(dir);
            return;
        }
        let _ = git_ok(dir, &["rebase", "--abort"]);
        if !rebase_in_progress(dir) {
            unmark_rebase(dir);
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(100 * u64::from(n)));
    }
}

/// A rebase the run started for a seat that is idle or gone and that did not
/// apply (`wsp-328`): put back, so the tree is as the member left it and not
/// stopped mid-rebase for whoever opens it next. Nobody is in the tree to
/// resolve it, so the refusal goes to the person.
///
/// **The conflicting paths first, and what to run** (`wsp-338`). git's stderr
/// carries whatever the repository's hooks print during the rebase, ahead of
/// the conflict: on retro-8 the refusal read "deps: compound -> /mnt/…
/// (unchanged; a sibling of the main checkout …)", cut there, and named neither
/// the file nor a verb. The paths are read before the abort clears them, and
/// git's own lines (`CONFLICT`, `error:`, `fatal:`) are kept after, the hooks'
/// left out.
fn abort_rebase(dir: &Path, onto: &str, why: &str) -> String {
    let paths = conflicted(dir);
    stop_rebase(dir);
    let d = util::contract(dir);
    let git_said: Vec<&str> = why
        .lines()
        .filter_map(|l| ["CONFLICT", "error:", "fatal:"].iter().find_map(|k| l.find(k)).map(|at| l[at..].trim()))
        .collect();
    let git_said = if git_said.is_empty() { why.trim().to_string() } else { git_said.join("\n") };
    match paths.is_empty() {
        true => format!(
            "the rebase onto {onto} does not apply cleanly\nwsp: the rebase was aborted and {d} is as it was. \
             To clear it, in {d}: `git rebase {onto}`, fix what git names, `git rebase --continue`\ngit said: {git_said}"
        ),
        false => {
            let p = paths.join(", ");
            format!(
                "the rebase onto {onto} does not apply cleanly: conflict in {p}\nwsp: the rebase was aborted and {d} is as it was. \
                 To clear it, in {d}: `git rebase {onto}`, resolve {p}, `git rebase --continue`\ngit said: {git_said}"
            )
        }
    }
}

/// The paths a stopped rebase left unmerged in `dir`.
fn conflicted(dir: &Path) -> Vec<String> {
    git(dir, &["diff", "--name-only", "--diff-filter=U"])
        .unwrap_or_default()
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(str::to_string)
        .collect()
}

/// What reached the trunk.
pub struct Landed {
    /// The commits that landed, newest first.
    pub commits: Vec<String>,
    /// The stat lines of what they changed.
    pub files: Vec<String>,
    /// The trunk commit they landed on top of.
    pub base: Option<String>,
    /// The trunk's tip now, which is the branch's.
    pub sha: String,
}

/// Why a land did not happen. Each carries what to print.
#[derive(Debug, PartialEq, Eq)]
pub enum Refusal {
    Dirty(String),
    Detached(String),
    RebaseConflict(String),
    NotFastForward(String),
    /// The branch is already in the trunk: not a failure.
    Nothing(String),
    /// A shared row's push lost the race: the remote's trunk moved since, the
    /// push was refused, and the local trunk was brought level with the remote
    /// (wsp-468). Nothing landed; a rebase onto it and another try is owed.
    Raced(String),
    /// A shared row's push failed for another reason (no such remote, nobody
    /// answering): nothing landed, here or there.
    Unpushed(String),
}

impl Refusal {
    pub fn text(&self) -> &str {
        match self {
            Refusal::Dirty(s)
            | Refusal::Detached(s)
            | Refusal::RebaseConflict(s)
            | Refusal::NotFastForward(s)
            | Refusal::Nothing(s)
            | Refusal::Raced(s)
            | Refusal::Unpushed(s) => s,
        }
    }
}

/// How a land gets the branch onto the trunk.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// Rebase first; a conflict is the author's to resolve.
    Rebase,
    /// Rebase first; a conflict is aborted (the run's land for an idle seat).
    ForRun,
    /// No rebase: the trunk has not moved since the work was checked, and if it
    /// has, nothing is landed unchecked.
    FastForward,
}

/// The remote a shared row's landing pushes the trunk to (wsp-468): the
/// project's `remote:`, `origin` where it names none. `None` for a private
/// row, which lands on the local trunk only, exactly as it always has.
fn shared_remote(store: &Store, task: &str) -> Option<String> {
    let t = store.find_task(task)?;
    if t.workspace.is_private() {
        return None;
    }
    let project = crate::model::project_of(&t).and_then(|p| store.project(&p));
    Some(project.map_or_else(|| crate::model::DEFAULT_REMOTE.to_string(), |p| p.remote().to_string()))
}

/// Whether git's refusal of a push is the remote having moved (a lost race)
/// rather than the push failing.
fn push_rejected(said: &str) -> bool {
    ["[rejected]", "non-fast-forward", "fetch first"].iter().any(|w| said.contains(w))
}

/// Pushes `on` to `remote`'s `branch`, fast-forward only (no force: the remote
/// refuses anything else). A refusal because the remote moved fetches it and
/// brings the local trunk level with it, so the rebase that follows is onto
/// what the remote holds: [`Refusal::Raced`]. wsp writes no URL; the remote is
/// the clone's own.
fn push_trunk(trunk: &Path, remote: &str, on: &str, branch: &str) -> Result<(), Refusal> {
    let Err(said) = git_ok(trunk, &["push", "--quiet", remote, &format!("{on}:refs/heads/{branch}")]) else { return Ok(()) };
    if !push_rejected(&said) {
        return Err(Refusal::Unpushed(format!(
            "the push of {on} to {remote}/{branch} failed: {said}\nwsp: nothing was landed, here or on {remote}"
        )));
    }
    let tracking = format!("refs/remotes/{remote}/{branch}");
    if let Err(e) = git_ok(trunk, &["fetch", "--quiet", remote, &format!("+refs/heads/{branch}:{tracking}")]) {
        return Err(Refusal::Unpushed(format!(
            "{remote}/{branch} moved since this landing began and refused the push, and fetching it failed: {e}\nwsp: nothing was landed"
        )));
    }
    if let Err(e) = git_ok(trunk, &["merge", "--ff-only", "--no-autostash", "--quiet", &tracking]) {
        return Err(Refusal::NotFastForward(format!(
            "{remote}/{branch} moved since this landing began and refused the push, and {} would not follow it: {e}\nwsp: nothing was landed",
            util::contract(trunk)
        )));
    }
    Err(Refusal::Raced(format!(
        "the push to {remote}/{branch} lost a race: {remote} moved since this landing began, so it was refused; {branch} here is level with {remote} now, and nothing landed until a rebase onto it does"
    )))
}

/// The land, on a task's tree: the part of `wsp land` that is not printing.
/// Writes the `wsp: landed` line and nothing else on the row.
///
/// A shared row (wsp-468) lands through the project's shared remote: the
/// branch is pushed to the remote's trunk, fast-forward only, before the local
/// trunk moves, so a push that loses the race leaves both as they were apart
/// from the fetch ([`push_trunk`]); the landed line says `pushed to <remote>`.
fn land_task(store: &Store, w: &Where, mode: Mode) -> Result<Landed, Refusal> {
    // Committing is the agent's act and stays the agent's act: what is
    // uncommitted here is a decision nobody else can make, and landing around
    // it would be this command doing the one thing the whole arrangement exists
    // to stop — moving somebody's work without them.
    if dirty(&w.dir) {
        // …but say which "it". A tree whose files match HEAD has nothing to
        // commit, and telling its agent to commit sends it looking for work it
        // has already done. See [`index_only`]: the disagreement is the shared
        // index left behind a commit made through a private one, and `git
        // reset` is the whole of the fix. Untracked files are excluded because
        // then there genuinely is something here to commit.
        if index_only(&w.dir) && !untracked(&w.dir) {
            let d = util::contract(&w.dir);
            return Err(Refusal::Dirty(format!(
                "{d} has nothing uncommitted — its files match HEAD exactly\n\
                 wsp: what `git status` shows is the index, a commit behind after a commit made through a private GIT_INDEX_FILE — `git -C {d} reset` clears it and touches no file"
            )));
        }
        return Err(Refusal::Dirty(format!("{} has uncommitted work — commit it first", util::contract(&w.dir))));
    }
    // The branch is read off the tree, which is the whole of `worklist-025`:
    // `w.task` is the *current* id and the tree may be on a branch of the id it
    // had before a `wsp mv` renumbered it. See [`Where::on`] — asking `ahead`
    // for a branch that does not exist got the answer for one that had landed,
    // and this printed success over work still sitting on a branch. A detached
    // tree is refused rather than guessed at, [`judge`]'s rule for the same
    // reason: there is no branch here to compare with the trunk.
    let Some(on) = w.on() else {
        return Err(Refusal::Detached(format!(
            "{} is on a detached HEAD — nothing here names a branch to land",
            util::contract(&w.dir)
        )));
    };
    if ahead(&w.repo, &w.branch, &on).is_empty() {
        return Err(Refusal::Nothing(format!("{on} is already in {}", w.branch)));
    }

    let remote = shared_remote(store, &w.task);
    let result = landing(store, || {
        // Rebase first, so what reaches the trunk is a fast-forward and no
        // merge commit is ever made here. This is also where two
        // agents who edited one file meet, which is the arrangement working
        // rather than failing.
        // A branch already containing the trunk with a merge to keep is not
        // rebased at all: git would replay, and so drop, that merge.
        let keeps = !rebase_in_progress(&w.dir)
            && git_ok(&w.dir, &["merge-base", "--is-ancestor", &w.branch, "HEAD"]).is_ok()
            && brings_history(&w.dir, &w.branch, &[&w.task, &on]);
        if mode != Mode::FastForward && !keeps {
            if let Some(said) = merge_refusal(&w.dir, &w.branch, &[&w.task, &on], "wsp land") {
                return Ok(Err(Refusal::RebaseConflict(said)));
            }
            if let Err(e) = rebase_onto(&w.dir, &w.branch) {
                let said = if mode == Mode::ForRun {
                    abort_rebase(&w.dir, &w.branch, &e)
                } else {
                    format!(
                        "the rebase onto {} stopped: {e}\n\
                         wsp: it is your tree and your conflict — resolve it in {}, `git rebase --continue`, then `wsp land` again",
                        w.branch,
                        util::contract(&w.dir)
                    )
                };
                return Ok(Err(Refusal::RebaseConflict(said)));
            }
        }
        let landed = ahead(&w.repo, &w.branch, &on);
        if let Some(remote) = &remote {
            // What the merge below would refuse, said before anything reaches the remote.
            if git_ok(&w.repo, &["merge-base", "--is-ancestor", &w.branch, &on]).is_err() {
                return Ok(Err(Refusal::NotFastForward(format!("{on} is not on top of {}: it would not fast-forward", w.branch))));
            }
            if let Err(r) = push_trunk(&w.trunk, remote, &on, &w.branch) {
                return Ok(Err(r));
            }
        }
        // The trunk before the land. Not `<tip>~N`: that walks first parents
        // only, and overshoots where the commits landed hold a merge.
        let before = git(&w.trunk, &["rev-parse", &w.branch]).map(|s| s.trim().to_string());
        // `--ff-only` in the trunk rather than a push: the trunk is a checked-out
        // working tree, and this is the one form of update that refuses rather
        // than silently overwriting a file somebody has open there.
        // `--no-autostash` as in [`follow`]: with `merge.autostash` it would
        // stash that file and go ahead.
        if let Err(e) = git_ok(&w.trunk, &["merge", "--ff-only", "--no-autostash", "--quiet", &on]) {
            let t = util::contract(&w.trunk);
            let mut msg = format!("{t} would not fast-forward: {e}");
            // git's refusal names *local changes*, and the commonest reason
            // there are none is the one the commit procedure creates. Appended
            // rather than substituted: git is not wrong about itself, and the
            // reader is owed both what it said and what it meant. [`index_only`]
            // carries the incident and why this does not simply reset.
            if index_only(&w.trunk) {
                msg.push_str(&format!(
                    "\nwsp: there are no local changes there — the files in {t} match its HEAD exactly, and the whole disagreement is its index, \
                     left a commit behind by a commit made through a private GIT_INDEX_FILE\n\
                     wsp: `git -C {t} reset` clears it and touches no file, then `wsp land` again"
                ));
            }
            return Ok(Err(Refusal::NotFastForward(msg)));
        }
        Ok(Ok((landed, before)))
    });
    let (landed, base) = match result {
        Ok(Ok(l)) => l,
        Ok(Err(refusal)) => return Err(refusal),
        Err(e) => return Err(Refusal::NotFastForward(e)),
    };

    // The file list, printed after the fact against the trunk. This is step 4
    // of the commit procedure, and it is the check that has caught a wrong
    // commit twice — a fifth file riding along, invisible to `git diff --cached`
    // because that compares against HEAD as it was when you staged.
    let files: Vec<String> = base
        .as_ref()
        .and_then(|b| git(&w.trunk, &["show", "--stat", "--format=", &format!("{b}..{}", w.branch)]))
        .map(|s| s.lines().map(|l| l.trim().to_string()).filter(|l| !l.is_empty()).collect())
        .unwrap_or_default();

    // Nothing is removed here — see the module docs. The tree is left exactly
    // where it was, on its own branch, level with the trunk it just landed on,
    // ready for the next commit or for the same task being picked up again next
    // week. `wsp checkout --rm` ends it when the work is genuinely over.

    // The landing, on the task. `wsp land` wrote nothing at all until `wsp-147`,
    // so a branch reaching the trunk was invisible to everything in wsp that
    // does not read a reflog — and the verifier is keyed on this line, so a
    // member with no landing recorded falls back to `updated` and a governor's
    // note buys it a fresh verifier. The trunk's value, not the branch's: they
    // are the same commit here by construction, since the merge above was
    // `--ff-only`, and naming the trunk is what a reader checking the claim
    // will compare against.
    let sha = git(&w.trunk, &["rev-parse", &on]).map(|s| s.trim().to_string()).unwrap_or_default();
    // `base`, the commit before the ones that landed, is so `wsp check` can read
    // which paths this landing changed (`wsp-324`).
    if !sha.is_empty() {
        if let Some(mut t) = store.find_task(&w.task) {
            let line = format!("{} {sha} on {on}", crate::log::LANDED);
            if !t.section("Log").is_some_and(|l| l.contains(&line)) {
                let since = base.as_ref().map(|b| format!(" · since {b}")).unwrap_or_default();
                let pushed = remote.as_ref().map(|r| format!(" · {PUSHED_TO} {r}")).unwrap_or_default();
                t.log(&format!("{line}{since}{pushed}"));
                t.touch();
                let _ = store.save_task(&t);
            }
        }
    }
    Ok(Landed { commits: landed, files, base, sha })
}

/// Why `w`'s row is not landed here: it lands by merge (`wsp-350`), with the
/// PR to merge named where one can be found.
fn by_merge_refusal(store: &Store, w: &Where) -> Option<String> {
    let by = crate::lands::said(store, &w.task)?;
    let branch = w.on().unwrap_or_else(|| w.task.clone());
    let pr = open_pr(store, &w.task, &w.dir, &branch);
    Some(crate::lands::refusal(&w.task, &by, &branch, pr.as_deref()))
}

/// The url of the open PR from `branch`; `None` as [`open_pr_json`].
fn open_pr(store: &Store, task: &str, dir: &Path, branch: &str) -> Option<String> {
    let pr = open_pr_json(store, task, dir, branch, "url")?;
    pr.get("url")?.as_str().filter(|u| u.starts_with("http")).map(str::to_string)
}

/// `fields` of the open PR from `branch`, by `gh`, when the tree's remote is on
/// GitHub; `None` when there is none, `gh` is not there, or the remote is
/// elsewhere. Never asked of a tree with no GitHub remote, so a test fixture
/// starts no `gh`.
pub fn open_pr_json(store: &Store, task: &str, dir: &Path, branch: &str, fields: &str) -> Option<serde_json::Value> {
    let remote = store
        .find_task(task)
        .and_then(|t| crate::model::project_of(&t))
        .and_then(|p| store.project(&p))
        .map(|p| p.remote().to_string())
        .unwrap_or_else(|| crate::model::DEFAULT_REMOTE.to_string());
    let url = git(dir, &["remote", "get-url", &remote])?;
    if !url.contains("github") {
        return None;
    }
    let mut gh = wsp_base::calls::Command::new("gh");
    gh.args(["pr", "list", "--head", branch, "--state", "open", "--json", fields])
        .current_dir(dir)
        // No prompt: the daemon has nobody to answer one.
        .env("GH_PROMPT_DISABLED", "1");
    let out = answer_within(gh, GH_LIMIT)?;
    serde_json::from_slice::<Vec<serde_json::Value>>(&out).ok()?.into_iter().next()
}

/// How long `gh` may take before it is killed: the run cycle waits for it.
const GH_LIMIT: Duration = Duration::from_secs(30);

/// What `command` printed, if it succeeded within `limit`; else its process
/// group is killed, it is reaped, and the answer is `None`.
fn answer_within(mut command: wsp_base::calls::Command, limit: Duration) -> Option<Vec<u8>> {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        // A group of its own, so the kill reaches what it started.
        .process_group(0);
    let started = Instant::now();
    let mut child = command.spawn().ok()?;
    let mut stdout = child.stdout.take()?;
    let (send, said) = std::sync::mpsc::channel();
    // Drained while waiting, so a long answer never fills the pipe.
    std::thread::spawn(move || {
        let mut out = Vec::new();
        let read = std::io::Read::read_to_end(&mut stdout, &mut out);
        let _ = send.send(read.map(|_| out));
    });
    // The end of the output first: something it started may hold the pipe
    // after it has exited.
    if let Ok(Ok(out)) = said.recv_timeout(limit) {
        while started.elapsed() < limit {
            match child.try_wait() {
                Ok(Some(status)) => return status.success().then_some(out),
                Ok(None) => std::thread::sleep(Duration::from_millis(20)),
                Err(_) => break,
            }
        }
    }
    crate::host::Host::signal_group(&crate::host::LOCAL, child.id(), "KILL");
    let _ = child.kill();
    let _ = child.wait();
    None
}

/// Why the main checkout's files are not at what was just landed, or `None`
/// when they are. The land moves them itself, in this process, by the
/// `merge --ff-only` in [`land_task`], so this waits for nothing: it reads back
/// what that merge left (`wsp-976`). A later land on top is not a difference,
/// and neither is an edit to a file this one did not change.
fn checkout_behind(w: &Where, landed: &Landed) -> Option<String> {
    let on = trunk_branch(&w.trunk);
    if on.as_deref() != Some(w.branch.as_str()) {
        let now = on.map_or_else(|| "a detached HEAD".to_string(), |b| format!("branch {b}"));
        return Some(format!("it is on {now}, not {}", w.branch));
    }
    if git(&w.trunk, &["merge-base", "--is-ancestor", &landed.sha, "HEAD"]).is_none() {
        return Some(format!("its HEAD does not hold {}", landed.sha));
    }
    let names = |range: &[&str]| git(&w.trunk, &[&["diff", "--name-only", "--no-renames"], range].concat());
    let (Some(base), Some(differs)) = (landed.base.as_deref(), names(&["HEAD"])) else {
        return Some("its files could not be compared with the landed commit".to_string());
    };
    let Some(changed) = names(&[base, &landed.sha]) else {
        return Some("the paths this landing changed could not be read".to_string());
    };
    let stale: Vec<&str> = differs.lines().filter(|f| changed.lines().any(|c| c == *f)).collect();
    (!stale.is_empty()).then(|| format!("these landed files differ from its HEAD: {}", stale.join(", ")))
}

pub fn land(store: &Store, args: &Args) -> i32 {
    let p = util::Paint::new();
    let w = match locate(store, args, pick_work) {
        Ok(w) => w,
        Err(e) => {
            eprintln!("wsp: {e}");
            return 2;
        }
    };
    // Another user leased the row while this spoke was offline: nothing moves.
    if let Some(why) = (engine().refused)(store, &w.task) {
        eprintln!("{why}");
        return 1;
    }
    // `wsp-350`: a row that lands by merge reaches the trunk when a reviewer
    // merges its PR, and never by this verb — `--for-run` included.
    if let Some(why) = by_merge_refusal(store, &w) {
        eprintln!("{why}");
        return 1;
    }
    // One land moves one branch: what it would leave behind, in another
    // repository or its tree, is said before anything moves.
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/"));
    if let Some(why) = left_behind(&candidates(store, &cwd, &w.task), &w.task, "wsp land") {
        eprintln!("wsp: {why}");
        return 1;
    }
    if let Some(other) = other_trees(store, &w.task, &cwd).into_iter().find(|d| dirty(d)) {
        let files: Vec<String> = dirty_files(&other).into_iter().map(|(_, f)| f).collect();
        eprintln!(
            "wsp: {} has uncommitted work ({}), so nothing was landed — commit it (`wsp commit-help`) or revert it first",
            util::contract(&other),
            files.join(", ")
        );
        return 2;
    }

    if !w.dir.join(".git").exists() {
        eprintln!("wsp: no tree for {} under {} — nothing to land", w.task, w.searched());
        return 2;
    }
    let mode = if args.has("for-run") { Mode::ForRun } else { Mode::Rebase };
    let landed = match land_task(store, &w, mode) {
        Ok(l) => l,
        Err(Refusal::Nothing(said)) => {
            println!("{} {}", p.dim("nothing to land —"), p.dim(&said));
            return 0;
        }
        Err(r @ (Refusal::Dirty(_) | Refusal::Detached(_))) => {
            eprintln!("wsp: {}", r.text());
            return 2;
        }
        Err(r) => {
            eprintln!("wsp: {}", r.text());
            return 1;
        }
    };

    // Read before anything that follows a land can run in that checkout.
    let behind = checkout_behind(&w, &landed);
    if let Some(why) = &behind {
        eprintln!("wsp: landed, but the files in {} are not at the landed commit: {why}", util::contract(&w.trunk));
    }

    // `wsp-134`: a member reviewed before it landed is verified once it has.
    (engine().poke_task)(store, &w.task, "land");
    (engine().after_land)(store, &w.task);

    if args.json() {
        println!(
            "{}",
            json!({
                "task": w.task,
                "into": w.branch,
                "commits": landed.commits,
                "files": landed.files,
                "checkout_behind": behind,
            })
        );
        return 0;
    }

    println!("{} {} into {}", p.green("✓"), p.bold(&format!("{} commit(s)", landed.commits.len())), w.branch);
    for c in landed.commits.iter().rev() {
        println!("  {c}");
    }
    for f in &landed.files {
        println!("  {}", p.dim(f));
    }
    if let Some(next) = still_wants_review(store.find_task(&w.task).map(|t| t.status()), &w.task) {
        println!("{}", p.dim(&next));
    }
    0
}

/// The land's last line while the row is still being worked: a land is not the
/// end of a row, `wsp review` is, and every seat is told so — `wsp-358`.
fn still_wants_review(status: Option<crate::model::Status>, task: &str) -> Option<String> {
    use crate::model::Status::*;
    match status? {
        Inbox | Todo | Doing | Blocked | Parked => {
            Some(format!("landed, not finished: end the row with `wsp submit {task}`"))
        }
        Review | Done => None,
    }
}

/// What the verifier's hold did to the trunk.
pub enum Verdict {
    /// Nothing to land: no tree, nothing ahead, a row that landed itself.
    Nothing,
    Landed {
        landed: Landed,
        /// The steps rerun after the trunk moved, all green.
        reran: Vec<String>,
    },
    /// The trunk is untouched; this is what is owed.
    Blocked(String),
    /// The trunk is untouched because the row lands by merge (`wsp-350`): the
    /// hold stands and nothing is owed by the member; the row lands when its PR
    /// merges. The text names the PR.
    ByMerge(String),
    /// The trunk is untouched because the tree holds uncommitted files
    /// (`wsp-605`). Not a block of the work: the hold stands and the land is
    /// owed, retried when the tree is clean. The text names the files.
    Dirty(String),
}

/// The uncommitted paths in a tree, each with its two-letter `git status`
/// code (` M`, `??`): what a dirty-tree refusal names (`wsp-605`).
pub fn dirty_files(dir: &Path) -> Vec<(String, String)> {
    git(dir, &["status", "--porcelain", "--untracked-files=all"])
        .unwrap_or_default()
        .lines()
        .filter(|l| l.len() > 3)
        .map(|l| (l[..2].to_string(), l[3..].trim().to_string()))
        .collect()
}

/// A hold's land refused on a dirty tree, said so a seat can tell "my checks
/// dirtied it" from "work I forgot" (`wsp-605`). The row was put up for review
/// at a clean tree (`ready_at` refuses a dirty one), so this is `git status`
/// after the checks run in it against before: a tracked file changed since is
/// one the checks write, a new file the tree records as a check step's is that
/// step's (`wsp-926`), and any other new file is either a check's output or
/// work nobody committed.
pub fn dirty_refusal(dir: &Path, files: &[(String, String)]) -> String {
    let tree = util::contract(dir);
    let (theirs, rest) = check_split(dir, files);
    let (written, added) = dirty_split(&rest);
    let mut out = format!("wsp: {tree} has uncommitted work, so the hold's land is owed and nothing was landed");
    if !written.is_empty() {
        out.push_str(&format!(
            "\n  changed since the row was put up clean, so written by the checks run in it (a check that rewrites tracked files): {}",
            dirty_names(&written)
        ));
    }
    out.extend(theirs.iter().map(String::as_str));
    if !added.is_empty() {
        out.push_str(&format!("\n  new since the row was put up clean — a check's output, or work nobody committed: {}", dirty_names(&added)));
    }
    let mut todo = Vec::new();
    if !rest.is_empty() {
        todo.push(format!("revert what the checks wrote (`git -C {tree} checkout -- <file>`) or commit what is work"));
    }
    if !theirs.is_empty() {
        todo.push(CHECKS_OWN.to_string());
    }
    out.push_str(&format!("\n  {}; the run lands the hold once the tree is clean, with no new verifier", todo.join("; ")));
    out
}

type Entries<'a> = Vec<&'a (String, String)>;

/// `git status --porcelain` entries split into tracked paths changed and
/// untracked paths new, which the refusals name apart.
fn dirty_split<'a>(files: &[&'a (String, String)]) -> (Entries<'a>, Entries<'a>) {
    files.iter().copied().partition(|(code, _)| code != "??")
}

fn dirty_names(v: &[&(String, String)]) -> String {
    v.iter().map(|(_, f)| f.as_str()).collect::<Vec<_>>().join(", ")
}

/// [`dirty_refusal`]'s words for a member's exit (`wsp submit`, the exit
/// plan's V1): every path named, tracked apart from new apart from what a check
/// step created, once the project's `## Artefacts` have been taken out — what
/// is left is work, or a check's output the project has not declared. With the
/// words, what the exit's refusal says would make it accepted.
pub fn dirty_submit_refusal(dir: &Path, row: &str, files: &[(String, String)]) -> (String, &'static str) {
    let tree = util::contract(dir);
    let (theirs, rest) = check_split(dir, files);
    let (written, added) = dirty_split(&rest);
    let mut out = format!("wsp: {tree} has uncommitted work that is not one of the project's ## Artefacts, so {row} is not submitted");
    if !written.is_empty() {
        out.push_str(&format!("\n  changed, tracked: {}", dirty_names(&written)));
    }
    out.extend(theirs.iter().map(String::as_str));
    if !added.is_empty() {
        out.push_str(&format!("\n  new, untracked — a check's output, or work nobody committed: {}", dirty_names(&added)));
    }
    let mut todo = Vec::new();
    if !rest.is_empty() {
        todo.push(format!("commit what is work (`wsp commit-help`) and revert what a check wrote (`git -C {tree} checkout -- <file>`)"));
    }
    if !theirs.is_empty() {
        todo.push(CHECKS_OWN.to_string());
    }
    todo.push("a check's output the project always writes belongs in its ## Artefacts, which is the person's to add".into());
    out.push_str(&format!("\n  {}", todo.join("; ")));
    let write = match (theirs.is_empty(), rest.is_empty()) {
        (true, _) => "a clean tree: commit it (wsp commit-help)",
        (false, true) => "a clean tree: delete what the check wrote",
        (false, false) => "a clean tree: commit your work (wsp commit-help), delete what the check wrote",
    };
    (out, write)
}

const ROUNDS: usize = 3;

/// What a shared row's landed line says after its commit: `pushed to <remote>`.
pub const PUSHED_TO: &str = "pushed to";

/// The land a hold performs, in the member's own tree. The trunk is landed
/// on only by a fast-forward of exactly what was checked: when it moved since,
/// the branch is rebased onto it and only the checks the rebase can have
/// affected are rerun ([`crate::check::affected`]), up to [`ROUNDS`] times.
pub fn land_verdict(store: &Store, task: &str) -> Verdict {
    let repos = candidates(store, Path::new("/"), task);
    let Ok(w) = pick_work(repos.clone(), task) else { return Verdict::Nothing };
    // A branch with work and no tree is not nothing to land, and with work in
    // two repositories neither is known to be what the verifier read.
    let left = || left_behind(&repos, task, "wsp submit").map(|why| Verdict::Blocked(format!("wsp: the hold could not land {task}: {why}")));
    if !w.dir.join(".git").exists() {
        return left().unwrap_or(Verdict::Nothing);
    }
    if let Some(why) = (engine().refused)(store, &w.task) {
        return Verdict::Blocked(why);
    }
    if let Some(why) = by_merge_refusal(store, &w) {
        return Verdict::ByMerge(why);
    }
    if let Some(refused) = left() {
        return refused;
    }
    let tree = util::contract(&w.dir);
    let moved = |w: &Where| git_ok(&w.dir, &["merge-base", "--is-ancestor", &w.branch, "HEAD"]).is_err();
    let mut reran: Vec<String> = Vec::new();
    let mut rebases = 0;
    let mut races = 0;
    loop {
        if !moved(&w) {
            return match land_task(store, &w, Mode::FastForward) {
                Ok(landed) => Verdict::Landed { landed, reran },
                Err(Refusal::Nothing(_)) => Verdict::Nothing,
                // A shared row's push lost the race (wsp-468): the trunk here
                // is level with the remote now, so the rebase onto it and the
                // rerun of what it can affect follow, then another push — at
                // most ROUNDS more, then the row is blocked naming the race.
                Err(Refusal::Raced(_)) if races < ROUNDS => {
                    races += 1;
                    continue;
                }
                Err(Refusal::Raced(said)) => Verdict::Blocked(format!(
                    "wsp: the hold could not land {task}: it lost the race to the shared remote {} times — {said}; nothing was landed, \
                     `wsp submit` again when the remote settles",
                    races + 1
                )),
                Err(Refusal::NotFastForward(_)) if moved(&w) => continue,
                // Only the index disagrees: `git reset` is the whole fix, and the land is owed as for any dirty tree.
                Err(Refusal::Dirty(t)) if t.contains("nothing uncommitted") => Verdict::Dirty(format!("wsp: the hold could not land {task}: {t}")),
                Err(Refusal::Dirty(_)) => Verdict::Dirty(dirty_refusal(&w.dir, &dirty_files(&w.dir))),
                Err(r) => Verdict::Blocked(format!("wsp: the hold could not land {task}: {}", r.text())),
            };
        }
        if rebases == ROUNDS {
            return Verdict::Blocked(format!(
                "wsp: {} moved {ROUNDS} times while its checks ran — the trunk is moving faster than they finish, so nothing was landed; \
                 `wsp submit` again when it settles",
                w.branch
            ));
        }
        rebases += 1;
        if dirty(&w.dir) {
            return Verdict::Dirty(dirty_refusal(&w.dir, &dirty_files(&w.dir)));
        }
        if let Some(said) = merge_refusal(&w.dir, &w.branch, &[&w.task, &w.on().unwrap_or_default()], "wsp submit") {
            return Verdict::Blocked(format!("wsp: {said}"));
        }
        let old_head = git(&w.dir, &["rev-parse", "HEAD"]).map(|s| s.trim().to_string()).unwrap_or_default();
        let old_base = git(&w.dir, &["merge-base", &w.branch, "HEAD"]).map(|s| s.trim().to_string()).unwrap_or_default();
        if let Err(e) = rebase_onto(&w.dir, &w.branch) {
            let said = abort_rebase(&w.dir, &w.branch, &e);
            return Verdict::Blocked(format!(
                "wsp: {} moved since the rebase and the rebase does not apply: {said}\nresolve it in {tree}, then `wsp submit` again",
                w.branch
            ));
        }
        let new_head = git(&w.dir, &["rev-parse", "HEAD"]).map(|s| s.trim().to_string()).unwrap_or_default();
        let new_base = git(&w.dir, &["rev-parse", &w.branch]).map(|s| s.trim().to_string()).unwrap_or_default();
        let paths = |a: &str, b: &str| -> Vec<String> {
            git(&w.dir, &["diff", "--name-only", a, b]).unwrap_or_default().lines().map(|l| l.trim().to_string()).filter(|l| !l.is_empty()).collect()
        };
        let pulled_in = paths(&old_base, &new_base);
        let ours = paths(&old_base, &old_head);
        match (engine().rerun)(store, task, &w.dir, &new_head, &old_base, &pulled_in, &ours) {
            Rerun::Unplanned(why) => {
                return Verdict::Blocked(format!(
                    "wsp: {} moved and the rebase pulled in {} path(s), but the checks it can affect could not be planned: {why} — nothing was landed; \
                     `wsp submit` again once that is fixed",
                    w.branch,
                    pulled_in.len()
                ))
            }
            // The one reason to run nothing: the plan was made and none of it is affected.
            Rerun::Nothing => continue,
            Rerun::NoLock(why) => return Verdict::Blocked(format!("wsp: the rerun after the trunk moved could not start: {why}")),
            Rerun::Failed(owed) => {
                return Verdict::Blocked(format!(
                    "wsp: {} moved while you waited and the rebase pulled in {} path(s); rerunning the checks it can affect failed.\n{owed}",
                    w.branch,
                    pulled_in.len(),
                ))
            }
            Rerun::Ran(names) => reran.extend(names),
        }
    }
}

/// The verbs this module answers to, each with the help it carries. `main` and
/// the help text are assembled from these; nothing in `main.rs` names them.
pub const VERBS: &[crate::verbs::Verb] = &[
    crate::verbs::Verb {
        names: &["checkout"],
        run: checkout,
        help: &[
            crate::verbs::Help {
                section: crate::verbs::Section::Agents,
                order: 70,
                text: r##"  wsp checkout [<id>] [-n]          a working tree of your own for the task in
                                    hand, under .worktrees/, on its own branch —
                                    nobody else's edits are in it and yours are
                                    in nobody else's commit"##,
            },
            crate::verbs::Help {
                section: crate::verbs::Section::Agents,
                order: 80,
                text: r##"  wsp checkout [<id>] --rm [--force] [-n]  end it, when the task is genuinely
                                    over; the branch stays if it holds work, and
                                    --force is needed to lose uncommitted work.
                                    -n on any of the three says what it would do
                                    and does none of it"##,
            },
            crate::verbs::Help {
                section: crate::verbs::Section::Agents,
                order: 90,
                text: r##"  wsp checkout --sweep [-n] [--all-roots]
                                    …or every tree here whose task is closed and
                                    nobody removed; skips any tree somebody is
                                    standing in or has work in, -n to look first;
                                    --all-roots does every project's roots"##,
            },
        ],
    },
    crate::verbs::Verb {
        names: &["land"],
        run: land,
        help: &[
            crate::verbs::Help {
                section: crate::verbs::Section::Agents,
                order: 100,
                text: r##"  wsp land [<id>]                   rebase it onto the trunk and fast-forward the
                                    trunk onto it; prints what actually moved.
                                    The tree stays — landing is not finishing.
                                    A member of a run does not type it: `wsp
                                    review` marks it ready and the verifier's
                                    `wsp verified --holds` lands it"##,
            },
        ],
    },
];

#[cfg(test)]
mod gh_bound_tests {
    use super::*;

    #[test]
    fn the_open_pr_a_gh_answers_with_is_read_on_a_github_remote_only() {
        let env = util::isolated("co-gh-pr");
        let store = Store::at(env.home(), env.state());
        let repo = env.path("repo");
        wsp_testkit::repo(&repo);
        wsp_testkit::git(&repo, &["remote", "add", "origin", "https://elsewhere.invalid/o/r.git"]);
        let url = "https://github.com/o/r/pull/7";
        let _gh = wsp_testkit::StubGh::open_pr(&env.path("bin"), "t-1", url, "0123abcd");
        let ask = |branch: &str| open_pr_json(&store, "t-1", &repo, branch, "url,headRefOid,headRefName");
        assert_eq!(ask("t-1"), None, "no GitHub remote");

        wsp_testkit::git(&repo, &["remote", "set-url", "origin", "https://github.invalid/o/r.git"]);
        let pr = ask("t-1").expect("the stub's PR");
        assert_eq!((pr["url"].as_str(), pr["headRefOid"].as_str(), pr["headRefName"].as_str()), (Some(url), Some("0123abcd"), Some("t-1")));
        assert_eq!(open_pr(&store, "t-1", &repo, "t-1").as_deref(), Some(url));
        assert_eq!(ask("t-2"), None, "an empty list is no PR");
    }

    fn sh(script: &str, limit: Duration) -> Option<Vec<u8>> {
        let mut c = wsp_base::calls::Command::new("sh");
        c.args(["-c", script]);
        answer_within(c, limit)
    }

    #[test]
    fn a_gh_that_hangs_is_given_up_and_one_that_answers_is_read_whole() {
        let long = Duration::from_secs(10);
        assert_eq!(sh("head -c 1000000 /dev/zero", long).map(|o| o.len()), Some(1_000_000), "past a pipe's buffer");
        assert_eq!(sh("echo no; exit 1", long), None);
        // Hung itself, hung with its output closed, and gone with a child of
        // its own still holding the pipe.
        for script in ["sleep 30", "exec >&-; sleep 30", "sleep 30 & echo '[]'"] {
            let started = Instant::now();
            assert_eq!(sh(script, Duration::from_millis(300)), None, "{script}");
            assert!(started.elapsed() < long, "{script} took {:?}", started.elapsed());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wsp_base::calls::Command;

    #[test]
    fn a_land_on_a_row_still_being_worked_names_wsp_review_last() {
        use crate::model::Status;
        let line = still_wants_review(Some(Status::Doing), "wsp-9").unwrap();
        assert!(line.contains("`wsp submit wsp-9`") && line.is_ascii(), "{line}");
        assert_eq!(still_wants_review(Some(Status::Review), "wsp-9"), None, "already reviewed");
        assert_eq!(still_wants_review(Some(Status::Done), "wsp-9"), None);
        assert_eq!(still_wants_review(None, "wsp-9"), None, "not in the store");
    }

    /// A directory to stand a repository in, and an empty store beside it:
    /// [`checkout_dir`] resolves a task's former ids out of the *ambient*
    /// store, so every test here reads whatever the developer has renamed
    /// today unless it is pointed somewhere else. See
    /// [`crate::util::isolated`], and note that one test takes one — a
    /// second on the same thread waits for the first.
    fn scratch(name: &str) -> (util::Isolated, PathBuf) {
        let env = util::isolated(&format!("co-{name}"));
        let dir = env.path("repo");
        std::fs::create_dir_all(&dir).unwrap();
        (env, dir)
    }

    fn run(dir: &Path, args: &[&str]) {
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

    /// Every branch in the repository is a task the store still knows by that
    /// name — the ordinary case, and the one that leaves [`sweep`]'s tree rules
    /// exactly as they were.
    fn all_ours(_: &str) -> Whose {
        Whose::Task
    }

    fn repo(dir: &Path) {
        wsp_testkit::repo(dir);
        std::fs::write(dir.join("kept.txt"), "one\n").unwrap();
        run(dir, &["add", "kept.txt"]);
        run(dir, &["commit", "--quiet", "-m", "first"]);
    }

    /// `wsp-230`: what a barrier check is opened against is the trunk branch's
    /// commit, read from the trunk wherever the caller stands — not a task
    /// tree's HEAD, which is the work being checked rather than the trunk.
    #[test]
    fn the_trunk_tip_is_the_trunk_branch_whichever_tree_asks() {
        let (_env, dir) = scratch("tip");
        repo(&dir);
        let wt = checkout_dir(&dir, "t-1");
        ensure(&dir, &wt, "t-1", "master").unwrap();
        std::fs::write(wt.join("mine.txt"), "mine\n").unwrap();
        run(&wt, &["add", "mine.txt"]);
        run(&wt, &["commit", "--quiet", "-m", "mine"]);
        let master = git(&dir, &["rev-parse", "master"]).unwrap().trim().to_string();
        assert_eq!(trunk_tip(&dir.display().to_string()).as_deref(), Some(master.as_str()));
        assert_eq!(trunk_tip(&wt.display().to_string()).as_deref(), Some(master.as_str()), "not the tree's own commit");
        assert!(trunk_tip("/nonexistent/wsp-230").is_none());
    }

    /// `wsp-328`: the run landing for a gone seat puts a conflicting rebase
    /// back rather than leaving the member's tree stopped halfway.
    #[test]
    fn a_rebase_the_run_could_not_finish_is_aborted_and_leaves_the_tree_as_it_was() {
        let (_env, dir) = scratch("forrun");
        repo(&dir);
        let wt = checkout_dir(&dir, "t-7");
        ensure(&dir, &wt, "t-7", "master").unwrap();
        std::fs::write(wt.join("kept.txt"), "mine\n").unwrap();
        run(&wt, &["commit", "--quiet", "-am", "mine"]);
        std::fs::write(dir.join("kept.txt"), "theirs\n").unwrap();
        run(&dir, &["commit", "--quiet", "-am", "theirs"]);

        let e = git_ok(&wt, &["rebase", "master"]).unwrap_err();
        let said = abort_rebase(&wt, "master", &e);
        assert!(said.contains("does not apply cleanly") && said.contains("is as it was"), "{said}");
        assert!(!git(&wt, &["status"]).unwrap().contains("rebase in progress"), "left mid-rebase");
        assert!(!dirty(&wt), "the tree is clean again");
        assert_eq!(ahead(&dir, "master", "t-7").len(), 1, "and its commit is still its own");
    }

    /// `wsp-338`, compound-react-040 on retro-8: the refusal a person read was
    /// a hook's "deps: compound -> …" line, cut short — no file, no verb. A
    /// conflict in `deps` behind that chatter leads with the path and what to run.
    #[test]
    fn a_rebase_the_run_could_not_finish_names_the_conflicting_path_and_the_verbs_not_the_hooks_chatter() {
        let (_env, dir) = scratch("forrundeps");
        repo(&dir);
        std::fs::write(dir.join("deps"), "compound -> ../compound\n").unwrap();
        run(&dir, &["add", "deps"]);
        run(&dir, &["commit", "--quiet", "-m", "deps"]);
        let wt = checkout_dir(&dir, "t-8");
        ensure(&dir, &wt, "t-8", "master").unwrap();
        std::fs::write(wt.join("deps"), "compound -> /mnt/data/src/private/compound\n").unwrap();
        run(&wt, &["commit", "--quiet", "-am", "mine"]);
        std::fs::write(dir.join("deps"), "compound -> ../../compound\n").unwrap();
        run(&dir, &["commit", "--quiet", "-am", "theirs"]);

        let e = git_ok(&wt, &["rebase", "master"]).unwrap_err();
        let chatter = format!("deps: compound -> /mnt/data/src/private/compound (unchanged; a sibling of the main checkout)\n{e}");
        let said = abort_rebase(&wt, "master", &chatter);
        let head = said.lines().next().unwrap_or_default();
        assert!(head.contains("does not apply cleanly: conflict in deps"), "the path first: {said}");
        assert!(said.contains("`git rebase master`") && said.contains("resolve deps") && said.contains("`git rebase --continue`"), "the verbs: {said}");
        assert!(said.contains("is as it was"), "{said}");
        assert!(!said.contains("a sibling of the main checkout"), "not the hook's line: {said}");
        assert!(!git(&wt, &["status"]).unwrap().contains("rebase in progress"), "left mid-rebase");
    }

    /// A branch holding a merge commit lands by fast-forward while it contains
    /// the trunk; once the trunk moves past it, it is sent back to merge, and a
    /// linear branch is still sent to rebase.
    #[test]
    fn a_merge_row_the_trunk_moved_past_is_told_to_merge_and_keeps_its_merge() {
        let env = util::isolated("co-mergerow");
        let dir = lane(&env, "p", "p-001");
        let store = Store::open();
        let tree = checkout_dir(&dir, "p-001");
        ensure(&dir, &tree, "p-001", "master").unwrap();
        let commit = |at: &Path, file: &str, text: &str| {
            std::fs::write(at.join(file), text).unwrap();
            run(at, &["add", file]);
            run(at, &["commit", "--quiet", "-m", text]);
        };
        let head = |at: &Path| git(at, &["rev-parse", "HEAD"]).unwrap();
        run(&tree, &["checkout", "--quiet", "-b", "side"]);
        commit(&tree, "side.txt", "side");
        run(&tree, &["checkout", "--quiet", "p-001"]);
        commit(&tree, "shared.txt", "mine");
        run(&tree, &["merge", "--quiet", "--no-ff", "-m", "merge side", "side"]);
        commit(&dir, "shared.txt", "theirs");

        let before = head(&tree);
        let Prepared::Refused(said) = rebase_ready(&store, "p-001") else { panic!("not sent back") };
        assert!(said.contains("`git merge master`") && said.contains("Do not run `git rebase master`"), "{said}");
        let w = pick(vec![dir.clone()], "p-001").unwrap();
        for mode in [Mode::Rebase, Mode::ForRun] {
            let Err(r) = land_task(&store, &w, mode) else { panic!("landed") };
            assert!(r.text().contains("`git merge master`"), "{}", r.text());
        }
        let Verdict::Blocked(said) = land_verdict(&store, "p-001") else { panic!("not blocked") };
        assert!(said.contains("`git merge master`") && !said.contains("--continue"), "{said}");
        assert_eq!(head(&tree), before, "the branch was moved");

        assert!(git_ok(&tree, &["merge", "--quiet", "master"]).is_err(), "a conflict to resolve");
        commit(&tree, "shared.txt", "both");
        let merged = head(&tree);
        assert!(land_task(&store, &w, Mode::Rebase).is_ok());
        assert_eq!(head(&dir), merged, "a fast-forward, merges kept");

        // A linear branch the trunk moved past into a conflict.
        commit(&tree, "shared.txt", "mine again");
        commit(&dir, "shared.txt", "theirs again");
        let Prepared::Refused(said) = rebase_ready(&store, "p-001") else { panic!("not sent back") };
        assert!(said.contains("`git rebase master`") && !said.contains("git merge"), "{said}");
    }

    /// `wsp-976`: the main checkout is read the moment `land` returns, and
    /// holds the landed change; where it does not, the reason is named.
    #[test]
    fn the_main_checkout_holds_the_landed_change_as_soon_as_land_returns() {
        let env = util::isolated("co-landread");
        let dir = lane(&env, "p", "p-001");
        let store = Store::open();
        let tree = checkout_dir(&dir, "p-001");
        ensure(&dir, &tree, "p-001", "master").unwrap();
        std::fs::write(tree.join("kept.txt"), "landed\n").unwrap();
        run(&tree, &["commit", "--quiet", "-am", "mine"]);

        assert_eq!(land(&store, &Args::synth("land", &["p-001"], &[])), 0);
        assert_eq!(std::fs::read_to_string(dir.join("kept.txt")).unwrap(), "landed\n");

        let w = pick(vec![dir.clone()], "p-001").unwrap();
        let head = |r: &str| git(&dir, &["rev-parse", r]).unwrap().trim().to_string();
        let landed = Landed { commits: Vec::new(), files: Vec::new(), base: Some(head("HEAD~1")), sha: head("HEAD") };
        assert_eq!(checkout_behind(&w, &landed), None);

        std::fs::write(dir.join("kept.txt"), "one\n").unwrap();
        let why = checkout_behind(&w, &landed).expect("a stale file was not named");
        assert!(why.contains("differ from its HEAD: kept.txt"), "{why}");

        run(&dir, &["checkout", "--quiet", "kept.txt"]);
        run(&dir, &["checkout", "--quiet", "-b", "aside", "HEAD~1"]);
        let why = checkout_behind(&w, &landed).expect("another branch was not named");
        assert!(why.contains("on branch aside, not master"), "{why}");
    }

    /// `wsp-1071`: neither of land's merges into the main checkout stashes the
    /// uncommitted work there, even where the config asks git to.
    #[test]
    fn land_leaves_uncommitted_work_in_the_main_checkout_unstashed() {
        let env = util::isolated("co-landstash");
        let dir = lane(&env, "p", "p-001");
        let store = Store::open();
        let tree = checkout_dir(&dir, "p-001");
        ensure(&dir, &tree, "p-001", "master").unwrap();
        std::fs::write(tree.join("kept.txt"), "landed\n").unwrap();
        run(&tree, &["commit", "--quiet", "-am", "mine"]);
        run(&dir, &["config", "merge.autostash", "true"]);
        let head = || git(&dir, &["rev-parse", "HEAD"]).unwrap();
        let before = head();
        let untouched = |merge: &str| {
            assert_eq!(head(), before, "{merge}: the trunk moved");
            assert_eq!(std::fs::read_to_string(dir.join("kept.txt")).unwrap(), "in progress\n", "{merge}: the checkout was touched");
            assert_eq!(git(&dir, &["stash", "list"]).unwrap(), "", "{merge}: the work was stashed");
        };
        std::fs::write(dir.join("kept.txt"), "in progress\n").unwrap();

        let w = pick(vec![dir.clone()], "p-001").unwrap();
        assert!(matches!(land_task(&store, &w, Mode::Rebase), Err(Refusal::NotFastForward(_))), "land_task");
        untouched("land_task");

        // The follow after a push the remote refused because it had moved.
        let (origin, other) = (env.path("origin.git"), env.path("other"));
        run(&dir, &["clone", "--quiet", "--bare", &dir.display().to_string(), &origin.display().to_string()]);
        run(&dir, &["remote", "add", "origin", &origin.display().to_string()]);
        run(&dir, &["clone", "--quiet", &origin.display().to_string(), &other.display().to_string()]);
        std::fs::write(other.join("kept.txt"), "theirs\n").unwrap();
        run(&other, &["commit", "--quiet", "-am", "theirs"]);
        run(&other, &["push", "--quiet", "origin", "HEAD:master"]);
        assert!(matches!(push_trunk(&dir, "origin", "p-001", "master"), Err(Refusal::NotFastForward(_))), "push_trunk");
        untouched("push_trunk");
    }

    /// A row whose only merges joined its own legs and pieces is rebased as a
    /// linear one is, once the trunk moves past it.
    #[test]
    fn a_row_with_joined_legs_and_pieces_is_rebased_and_lands() {
        let env = util::isolated("co-joinrow");
        let dir = lane(&env, "p", "p-001");
        let store = Store::open();
        let tree = checkout_dir(&dir, "p-001");
        ensure(&dir, &tree, "p-001", "master").unwrap();
        let commit = |at: &Path, file: &str| {
            std::fs::write(at.join(file), file).unwrap();
            run(at, &["add", file]);
            run(at, &["commit", "--quiet", "-m", file]);
        };
        // Two siblings joined as `leg_tree::join` does, their branches deleted.
        let join = |round: &str| {
            let names = [format!("p-001.{round}"), "p-001-2".to_string()];
            for name in &names {
                run(&tree, &["checkout", "--quiet", "-b", name, "p-001"]);
                commit(&tree, &format!("{name}-{round}.txt"));
                run(&tree, &["checkout", "--quiet", "p-001"]);
            }
            for name in &names {
                run(&tree, &["merge", "--quiet", "--no-edit", name]);
                run(&tree, &["branch", "--quiet", "-D", name]);
            }
            let merges = git(&tree, &["rev-list", "--merges", "master..HEAD"]).unwrap();
            assert!(!merges.trim().is_empty(), "no merge to rebase over");
        };
        let rebased = |before: &str| {
            assert!(git_ok(&dir, &["merge-base", "--is-ancestor", before, "HEAD"]).is_ok());
            assert_eq!(git(&dir, &["rev-list", "--merges", &format!("{before}..HEAD")]).unwrap().trim(), "");
        };
        let trunk_moves = |file: &str| {
            commit(&dir, file);
            git(&dir, &["rev-parse", "HEAD"]).unwrap().trim().to_string()
        };

        join("a");
        let before = trunk_moves("one.txt");
        assert!(matches!(rebase_ready(&store, "p-001"), Prepared::Rebased { .. }), "not rebased");
        let w = pick(vec![dir.clone()], "p-001").unwrap();
        assert!(land_task(&store, &w, Mode::Rebase).is_ok());
        rebased(&before);

        join("b");
        let before = trunk_moves("two.txt");
        let Verdict::Landed { landed, .. } = land_verdict(&store, "p-001") else { panic!("not landed") };
        assert_eq!(landed.base.as_deref(), Some(before.as_str()));
        rebased(&before);

        // The trunk unmoved: `wsp land` still flattens the joins.
        for (round, mode) in [("c", Mode::Rebase), ("d", Mode::ForRun)] {
            join(round);
            let before = git(&dir, &["rev-parse", "HEAD"]).unwrap().trim().to_string();
            assert!(land_task(&store, &w, mode).is_ok());
            rebased(&before);
        }

        // A holds verdict on an unmoved trunk fast-forwards them as they are,
        // and the base and diffstat across those merges start at the trunk.
        join("e");
        let before = git(&dir, &["rev-parse", "HEAD"]).unwrap().trim().to_string();
        let Verdict::Landed { landed, .. } = land_verdict(&store, "p-001") else { panic!("not landed") };
        assert_eq!(landed.base.as_deref(), Some(before.as_str()));
        assert!(!landed.files.iter().any(|f| f.contains("d-d.txt")), "{:?}", landed.files);
    }

    /// `wsp-571`: an `index.lock` held for a moment is waited out, not a
    /// refusal; a conflict is still returned at once.
    #[test]
    fn a_rebase_waits_out_a_transient_index_lock() {
        // a lock held for 2s, as the row's Done-when has it
        let (_env, dir) = scratch("lockretry");
        repo(&dir);
        let wt = checkout_dir(&dir, "t-8");
        ensure(&dir, &wt, "t-8", "master").unwrap();
        std::fs::write(wt.join("mine.txt"), "mine\n").unwrap();
        run(&wt, &["add", "mine.txt"]);
        run(&wt, &["commit", "--quiet", "-m", "mine"]);
        std::fs::write(dir.join("theirs.txt"), "theirs\n").unwrap();
        run(&dir, &["add", "theirs.txt"]);
        run(&dir, &["commit", "--quiet", "-m", "theirs"]);

        let lock = PathBuf::from(git(&wt, &["rev-parse", "--absolute-git-dir"]).unwrap().trim()).join("index.lock");
        std::fs::write(&lock, "").unwrap();
        let held = lock.clone();
        let releaser = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(2000));
            let _ = std::fs::remove_file(held);
        });
        let r = rebase_onto(&wt, "master");
        releaser.join().unwrap();
        assert!(r.is_ok(), "{r:?}");
        assert!(!rebase_in_progress(&wt), "a rebase-merge dir was left behind");
        assert_eq!(ahead(&dir, "master", "t-8").len(), 1);
        assert!(git_ok(&wt, &["merge-base", "--is-ancestor", "master", "HEAD"]).is_ok(), "not on the trunk's tip");
    }

    /// `compounding-615`: an abort that meets the lock too is tried again, so
    /// no `rebase-merge` directory is left for the member to be sent back on.
    #[test]
    fn an_abort_that_meets_the_lock_is_retried_until_the_rebase_is_gone() {
        let (_env, dir) = scratch("abortlock");
        repo(&dir);
        let wt = checkout_dir(&dir, "t-10");
        ensure(&dir, &wt, "t-10", "master").unwrap();
        std::fs::write(wt.join("kept.txt"), "mine\n").unwrap();
        run(&wt, &["commit", "--quiet", "-am", "mine"]);
        std::fs::write(dir.join("kept.txt"), "theirs\n").unwrap();
        run(&dir, &["commit", "--quiet", "-am", "theirs"]);
        let e = git_ok(&wt, &["rebase", "master"]).unwrap_err();
        assert!(rebase_in_progress(&wt), "the conflict should stop the rebase: {e}");

        let lock = PathBuf::from(git(&wt, &["rev-parse", "--absolute-git-dir"]).unwrap().trim()).join("index.lock");
        std::fs::write(&lock, "").unwrap();
        let held = lock.clone();
        let releaser = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(500));
            let _ = std::fs::remove_file(held);
        });
        let said = abort_rebase(&wt, "master", &e);
        releaser.join().unwrap();
        assert!(!rebase_in_progress(&wt), "a rebase-merge dir was left behind: {said}");
        assert!(!dirty(&wt), "the tree is clean again");
    }

    /// `compounding-615`: a rebase-merge dir an earlier wsp rebase left is put
    /// back and the rebase made on the first call; a member's own stopped
    /// rebase (no wsp mark) is not aborted.
    #[test]
    fn a_stop_wsp_left_is_rebased_clean_on_the_first_attempt() {
        let (_env, dir) = scratch("leftstop");
        repo(&dir);
        let wt = checkout_dir(&dir, "t-11");
        ensure(&dir, &wt, "t-11", "master").unwrap();
        std::fs::write(wt.join("kept.txt"), "mine\n").unwrap();
        run(&wt, &["commit", "--quiet", "-am", "mine"]);
        let before = git(&dir, &["rev-parse", "master"]).unwrap().trim().to_string();
        std::fs::write(dir.join("kept.txt"), "theirs\n").unwrap();
        run(&dir, &["commit", "--quiet", "-am", "theirs"]);
        // wsp's own rebase conflicts and is not aborted: a leftover
        assert!(rebase_onto(&wt, "master").is_err());
        assert!(rebase_in_progress(&wt), "the conflict should leave the stop");
        // the trunk now holds something that applies cleanly
        std::fs::write(dir.join("other.txt"), "x\n").unwrap();
        run(&dir, &["checkout", "--quiet", "-B", "master", &before]);
        run(&dir, &["add", "other.txt"]);
        run(&dir, &["commit", "--quiet", "-m", "other"]);
        let r = rebase_onto(&wt, "master");
        assert!(r.is_ok(), "{r:?}");
        assert!(!rebase_in_progress(&wt), "a rebase-merge dir was left behind");
        assert!(git_ok(&wt, &["merge-base", "--is-ancestor", "master", "HEAD"]).is_ok());
        assert_eq!(ahead(&dir, "master", "t-11").len(), 1);
    }

    /// `compounding-615`: a stop with no wsp mark is the member's own and is
    /// refused, not aborted.
    #[test]
    fn a_members_own_stopped_rebase_is_not_aborted() {
        let (_env, dir) = scratch("ownstop");
        repo(&dir);
        let wt = checkout_dir(&dir, "t-12");
        ensure(&dir, &wt, "t-12", "master").unwrap();
        std::fs::write(wt.join("kept.txt"), "mine\n").unwrap();
        run(&wt, &["commit", "--quiet", "-am", "mine"]);
        std::fs::write(dir.join("kept.txt"), "theirs\n").unwrap();
        run(&dir, &["commit", "--quiet", "-am", "theirs"]);
        git_ok(&wt, &["rebase", "master"]).unwrap_err();
        assert!(rebase_in_progress(&wt));
        let r = rebase_onto(&wt, "master");
        assert!(r.is_err());
        assert!(rebase_in_progress(&wt), "the member's rebase was aborted");
    }

    /// `compounding-615`: a rebase our own failed abort left stopped is put
    /// back and the rebase made, not returned as "already a rebase-merge".
    #[test]
    fn a_stop_left_by_a_failed_abort_is_not_a_refusal() {
        assert!(stale_stop("fatal: It seems that there is already a rebase-merge directory, and I wonder"));
        assert!(!stale_stop("CONFLICT (content): Merge conflict in kept.txt"));
    }

    /// `wsp-571`: a conflict is not retried, and the refusal names the files.
    #[test]
    fn a_rebase_conflict_is_sent_back_once_naming_the_files() {
        let (_env, dir) = scratch("conflictnames");
        repo(&dir);
        let wt = checkout_dir(&dir, "t-9");
        ensure(&dir, &wt, "t-9", "master").unwrap();
        std::fs::write(wt.join("kept.txt"), "mine\n").unwrap();
        run(&wt, &["commit", "--quiet", "-am", "mine"]);
        std::fs::write(dir.join("kept.txt"), "theirs\n").unwrap();
        run(&dir, &["commit", "--quiet", "-am", "theirs"]);

        let e = rebase_onto(&wt, "master").unwrap_err();
        assert!(!transient_lock(&e), "a conflict would be retried: {e}");
        assert!(e.contains("conflicting files: kept.txt"), "{e}");
        let said = abort_rebase(&wt, "master", &e);
        assert!(said.contains("kept.txt"), "{said}");
        assert!(!rebase_in_progress(&wt), "left mid-rebase");
    }

    /// The whole point, asserted end to end: work committed in one agent's tree
    /// reaches the trunk, and nothing else does.
    #[test]
    fn work_committed_in_a_tree_of_its_own_lands_on_the_trunk() {
        let (_env, dir) = scratch("land");
        repo(&dir);

        let wt = checkout_dir(&dir, "t-1");
        assert!(ensure(&dir, &wt, "t-1", "master").unwrap().fresh, "the tree was not new");
        std::fs::write(wt.join("mine.txt"), "mine\n").unwrap();
        run(&wt, &["add", "mine.txt"]);
        run(&wt, &["commit", "--quiet", "-m", "mine"]);

        // Another agent's edit, uncommitted, in the trunk. It must survive.
        std::fs::write(dir.join("theirs.txt"), "theirs\n").unwrap();

        assert_eq!(ahead(&dir, "master", "t-1").len(), 1);
        git_ok(&wt, &["rebase", "master"]).unwrap();
        git_ok(&dir, &["merge", "--ff-only", "--quiet", "t-1"]).unwrap();

        assert!(dir.join("mine.txt").exists(), "the work did not reach the trunk");
        assert_eq!(std::fs::read_to_string(dir.join("theirs.txt")).unwrap(), "theirs\n");
        assert!(
            git(&dir, &["log", "--format=%s", "-1"]).unwrap().contains("mine"),
            "the trunk is not at the landed commit"
        );
    }

    /// The three occurrences `wsp review` now reports, in the one repository,
    /// and the two it must stay quiet about.
    ///
    /// This is the half of `robustness-101` that is a **warning and not a
    /// refusal**, and the silences are why. A branch level with the trunk is
    /// `worklist-ui-003`, which landed itself and was right to; it is also
    /// `ui-007`, which had no diff to land and was right to. Both are correct
    /// at review, so a verb that spoke here would be teaching the reader that
    /// this line means nothing — and the two that are worth reading, the tree
    /// still holding files and the branch still holding commits, are the exact
    /// states `render-014` and `render-033` were in when they stopped.
    #[test]
    fn review_names_work_still_in_a_tree_or_still_off_the_trunk_and_is_quiet_otherwise() {
        let (_env, dir) = scratch("outstanding");
        repo(&dir);
        let wt = checkout_dir(&dir, "t-1");
        ensure(&dir, &wt, "t-1", "master").unwrap();
        let asked = || holding(&pick(vec![dir.clone()], "t-1").unwrap(), false, None);

        assert!(asked().is_empty(), "a tree just made holds nothing: {:?}", asked());

        // `render-014`: two modified files, nothing on the branch.
        std::fs::write(wt.join("mine.txt"), "mine\n").unwrap();
        let said = asked();
        assert_eq!(said.len(), 1, "{said:?}");
        assert!(said[0].starts_with("uncommitted work in"), "{}", said[0]);

        // `render-033`: committed, and never landed.
        run(&wt, &["add", "mine.txt"]);
        run(&wt, &["commit", "--quiet", "-m", "mine"]);
        assert_eq!(asked(), vec!["1 commit not on master — `wsp land t-1`?".to_string()]);

        // `worklist-ui-003`: it landed itself, and there is nothing to say.
        git_ok(&wt, &["rebase", "master"]).unwrap();
        git_ok(&dir, &["merge", "--ff-only", "--quiet", "t-1"]).unwrap();
        assert!(asked().is_empty(), "landed work was reported as outstanding: {:?}", asked());
    }

    /// A tree is a checkout, so the trunk's uncommitted work is not in it. This
    /// is the sweep made impossible rather than merely warned about: `git add`
    /// in one tree cannot see the other tree's files at all.
    #[test]
    fn another_agents_uncommitted_work_is_not_in_this_tree() {
        let (_env, dir) = scratch("isolated");
        repo(&dir);
        std::fs::write(dir.join("theirs.txt"), "theirs\n").unwrap();

        let wt = checkout_dir(&dir, "t-2");
        ensure(&dir, &wt, "t-2", "master").unwrap();
        assert!(!wt.join("theirs.txt").exists(), "another agent's file was in this tree");
        assert!(!dirty(&wt), "a fresh tree was already dirty");
    }

    /// Coming back to a task finds the commits it left, rather than a fresh
    /// branch — an agent releases a task and picks it up again all the time.
    #[test]
    fn coming_back_to_a_task_finds_the_branch_it_left() {
        let (_env, dir) = scratch("resume");
        repo(&dir);
        let wt = checkout_dir(&dir, "t-3");
        ensure(&dir, &wt, "t-3", "master").unwrap();
        std::fs::write(wt.join("wip.txt"), "wip\n").unwrap();
        run(&wt, &["add", "wip.txt"]);
        run(&wt, &["commit", "--quiet", "-m", "wip"]);

        git_ok(&dir, &["worktree", "remove", &wt.display().to_string()]).unwrap();
        assert!(ensure(&dir, &wt, "t-3", "master").unwrap().fresh, "the tree was not remade");
        assert!(wt.join("wip.txt").exists(), "the work left on the branch did not come back");
    }

    /// The leak this arrangement adds, found by something that runs anyway.
    ///
    /// Every version of the per-worktree rule so far has leaked trees, and none
    /// of the leaks was carelessness — a cleanup step at the end of a long
    /// piece of work is a step that gets abandoned when something more
    /// interesting happens. So the tell is a tree with nothing in it that the
    /// trunk has not already got, and a tree with real work in it is left
    /// alone however long it has stood there.
    #[test]
    fn a_tree_with_nothing_left_in_it_is_reported_and_one_with_work_is_not() {
        let (_env, dir) = scratch("stale");
        repo(&dir);
        let never_closed = |_: &str| false;
        let none_passed = |_: &str| false;

        let idle = checkout_dir(&dir, "t-idle");
        ensure(&dir, &idle, "t-idle", "master").unwrap();
        let busy = checkout_dir(&dir, "t-busy");
        ensure(&dir, &busy, "t-busy", "master").unwrap();
        std::fs::write(busy.join("wip.txt"), "wip\n").unwrap();
        run(&busy, &["add", "wip.txt"]);
        run(&busy, &["commit", "--quiet", "-m", "wip"]);

        let found = stale(&dir, &never_closed, &none_passed);
        assert_eq!(found.len(), 1, "wrong trees named: {:?}", names(&found));
        assert_eq!(found[0].task, "t-idle");
        assert_eq!(found[0].why, Why::Idle);

        // Uncommitted work counts as work: a tree is not litter because git has
        // not been told about what is in it yet.
        std::fs::write(idle.join("scratch.txt"), "not yet\n").unwrap();
        assert!(stale(&dir, &never_closed, &none_passed).is_empty(), "a tree with unsaved work was called finished");

        // A closed task ends its tree whatever is in it — the work is over, and
        // the tree outliving it is the leak.
        let closed = stale(&dir, &|id: &str| id == "t-busy", &none_passed);
        assert_eq!(closed[0].task, "t-busy");
        assert_eq!(closed[0].why, Why::Closed, "a closed task's tree was named for the wrong reason");
    }

    /// A repository with a project rooted at it, and a task in that project.
    fn lane(env: &util::Isolated, name: &str, task: &str) -> PathBuf {
        let dir = env.path(name);
        std::fs::create_dir_all(&dir).unwrap();
        repo(&dir);
        let store = Store::open();
        store.ensure_dirs().unwrap();
        let mut p = crate::model::Project::new(name);
        p.roots = vec![dir.display().to_string()];
        store.save_project(&p).unwrap();
        let mut t = crate::model::Task::new("a task", task);
        t.project = Some(name.to_string());
        store.save_task(&t).unwrap();
        dir
    }

    /// The failure this whole search exists for: the caller is standing in one
    /// repository and the tree is in the one the task's project is worked in.
    ///
    /// A governor is always in this position — it sits in its project's seat and
    /// cleans up after lanes rooted elsewhere — so the old answer, computed from
    /// cwd alone, was `no tree` for a tree that was plainly on disk. Twice on
    /// 2026-08-18, and silently, because that sentence is what a repository with
    /// nothing to clean up says too.
    #[test]
    fn a_tree_in_the_tasks_own_repository_is_found_from_a_different_one() {
        let (env, seat) = scratch("cross-repo");
        repo(&seat);
        let lane = lane(&env, "lane", "lane-1");
        let store = Store::open();

        // Where spawn would have put it: under the project's root, not the seat.
        ensure(&lane, &checkout_dir(&lane, "lane-1"), "lane-1", "master").unwrap();

        let repos = candidates(&store, &seat, "lane-1");
        assert_eq!(repos.len(), 2, "the task's own repository was not a candidate: {repos:?}");

        let w = pick(repos, "lane-1").expect("a tree that is on disk is findable");
        let want = util::real(&checkout_dir(&lane, "lane-1").display().to_string());
        assert_eq!(util::real(&w.dir.display().to_string()), want, "the search answered for the wrong repository");
        assert_eq!(
            util::real(&w.repo.display().to_string()),
            util::real(&lane.display().to_string()),
            "the tree was found but the repository it lives in was not"
        );
        assert_eq!(w.looked.len(), 2, "the seat was not searched first");
    }

    /// `--sweep --all-roots` (`wsp-548`): typed from a directory that is no
    /// repository, it takes the closed rows' trees in every project root and
    /// leaves the open row's; without it the same command is refused there.
    #[test]
    fn sweep_all_roots_takes_the_closed_trees_of_every_root() {
        let (env, _seat) = scratch("all-roots");
        let one = lane(&env, "one", "one-1");
        let two = lane(&env, "two", "two-1");
        let store = Store::open();
        let mut open = store.task("two-1").unwrap();
        open.set_status(crate::model::Status::Doing);
        store.save_task(&open).unwrap();
        let mut closed = store.task("one-1").unwrap();
        closed.set_status(crate::model::Status::Done);
        store.save_task(&closed).unwrap();
        let mut also = crate::model::Task::new("another", "two-2");
        also.project = Some("two".into());
        also.set_status(crate::model::Status::Done);
        store.save_task(&also).unwrap();
        for (root, t) in [(&one, "one-1"), (&two, "two-1"), (&two, "two-2")] {
            ensure(root, &checkout_dir(root, t), t, "master").unwrap();
        }
        let elsewhere = env.path("not-a-repo");
        std::fs::create_dir_all(&elsewhere).unwrap();
        let prev = std::env::current_dir().unwrap();
        std::env::set_current_dir(&elsewhere).unwrap();

        let refused = swept(&store, &Args::synth("checkout", &[], &[("sweep", "true")]));
        let kept = checkout_dir(&one, "one-1").join(".git").exists();
        let code = swept(&store, &Args::synth("checkout", &[], &[("sweep", "true"), ("all-roots", "true")]));
        std::env::set_current_dir(prev).unwrap();
        assert_eq!(refused, 2, "refused outside a repository");
        assert!(kept);
        assert_eq!(code, 0);
        assert!(!checkout_dir(&one, "one-1").exists(), "a closed row's tree is still in the first root");
        assert!(!checkout_dir(&two, "two-2").exists(), "a closed row's tree is still in the second root");
        assert!(checkout_dir(&two, "two-1").join(".git").exists(), "an open row's tree was swept");
    }

    /// Widening the search must not move where a tree is made, because a task
    /// can be worked in two repositories at once — `fork-006` had a tree in each
    /// on the day this was written — and standing in one is the only way to say
    /// which is meant. So the tree you are standing next to wins, and when
    /// neither has one the first candidate is still where `checkout` will make
    /// it.
    #[test]
    fn standing_in_a_repository_still_decides_which_one_gets_the_tree() {
        let (env, seat) = scratch("cwd-wins");
        repo(&seat);
        let lane = lane(&env, "lane", "lane-2");
        let store = Store::open();

        // Neither has a tree yet: the answer is the repository the caller is in,
        // which is the one `checkout` is about to make it in.
        let repos = candidates(&store, &seat, "lane-2");
        let w = pick(repos.clone(), "lane-2").expect("somewhere to make it");
        assert_eq!(
            util::real(&w.repo.display().to_string()),
            util::real(&seat.display().to_string()),
            "a tree with no home was placed away from the caller"
        );
        assert_eq!(w.searched().matches(" or ").count(), 1, "the failure message names one place, not both");

        // And with a tree in both, still the one the caller is standing in.
        ensure(&seat, &checkout_dir(&seat, "lane-2"), "lane-2", "master").unwrap();
        ensure(&lane, &checkout_dir(&lane, "lane-2"), "lane-2", "master").unwrap();
        let w = pick(repos, "lane-2").expect("a tree in both");
        assert_eq!(
            util::real(&w.dir.display().to_string()),
            util::real(&checkout_dir(&seat, "lane-2").display().to_string()),
            "the caller's own tree lost to the project root's"
        );
    }

    fn commit(tree: &Path, file: &str) {
        std::fs::write(tree.join(file), "work\n").unwrap();
        run(tree, &["add", "."]);
        run(tree, &["commit", "--quiet", "-m", file]);
    }

    /// A row of a project with two roots, with a tree in each.
    fn two_roots(name: &str) -> (util::Isolated, Store, PathBuf, PathBuf) {
        let (env, _) = scratch(name);
        let one = lane(&env, "one", "p-001");
        let two = env.path("two");
        std::fs::create_dir_all(&two).unwrap();
        repo(&two);
        let store = Store::open();
        let mut p = store.project("one").unwrap();
        p.roots.push(two.display().to_string());
        store.save_project(&p).unwrap();
        for root in [&one, &two] {
            ensure(root, &checkout_dir(root, "p-001"), "p-001", "master").unwrap();
        }
        (env, store, one, two)
    }

    /// `wsp-967`: the row's first-root tree is level with its trunk and the work
    /// is on the second root's branch. Submit is ready at that commit, and the
    /// hold lands it there.
    #[test]
    fn work_on_a_second_roots_branch_is_ready_at_its_commit_and_lands_there() {
        let (_env, store, one, two) = two_roots("second-root");
        let first = checkout_dir(&one, "p-001");
        let second = checkout_dir(&two, "p-001");
        commit(&second, "work.txt");
        let head = git(&second, &["rev-parse", "HEAD"]).unwrap().trim().to_string();
        let untouched = git(&one, &["rev-parse", "master"]);

        // Standing in the first root's tree, which is where the seat was spawned.
        let ready = ready_from(&store, "p-001", &first).unwrap();
        assert_eq!(ready, Some((head.clone(), "p-001".to_string())));
        assert!(member_tree(&store, "p-001").is_some_and(|t| same_dir(&t, &second)));

        assert!(matches!(land_verdict(&store, "p-001"), Verdict::Landed { .. }));
        assert_eq!(git(&two, &["rev-parse", "master"]).unwrap().trim(), head);
        assert_eq!(git(&one, &["rev-parse", "master"]), untouched);
    }

    /// `wsp-1123`: a member of a two-root row whose tree the run made in the
    /// first root goes to the second and runs `wsp checkout`: it gets a tree
    /// there, not the first root's back. From the first root it still gets the
    /// tree that stands, and `--rm` typed in a root with no tree still finds
    /// the one in the other.
    #[test]
    fn checkout_from_a_second_root_cuts_the_rows_tree_there() {
        let (env, _) = scratch("checkout-here");
        let one = lane(&env, "one", "p-001");
        let two = env.path("two");
        std::fs::create_dir_all(&two).unwrap();
        repo(&two);
        let store = Store::open();
        let mut p = store.project("one").unwrap();
        p.roots.push(two.display().to_string());
        store.save_project(&p).unwrap();
        let first = checkout_dir(&one, "p-001");
        let second = checkout_dir(&two, "p-001");
        ensure(&one, &first, "p-001", "master").unwrap();

        let prev = std::env::current_dir().unwrap();
        let verb = |at: &Path, flags: &[(&str, &str)]| {
            std::env::set_current_dir(at).unwrap();
            checkout(&store, &Args::synth("checkout", &["p-001"], flags))
        };
        let from_one = verb(&one, &[]);
        let made_in_one = second.join(".git").exists();
        let from_two = verb(&two, &[]);
        let made_in_two = second.join(".git").exists();
        // From the second root, with a tree in each, `--rm` takes the second's.
        let rm_two = verb(&two, &[("rm", "true")]);
        let after = (first.join(".git").exists(), second.join(".git").exists());
        // With no tree in the second root, `--rm` from there finds the first's.
        let rm_one = verb(&two, &[("rm", "true")]);
        std::env::set_current_dir(prev).unwrap();

        assert_eq!(from_one, 0);
        assert!(!made_in_one, "checkout from the first root made a tree in the second");
        assert_eq!(from_two, 0);
        assert!(made_in_two, "checkout from the second root did not cut a tree there");
        assert_eq!(rm_two, 0);
        assert_eq!(after, (true, false), "--rm from the second root took the wrong tree");
        assert_eq!(rm_one, 0);
        assert!(!first.exists(), "--rm from a root with no tree did not find the other root's");
    }

    fn land_verb(store: &Store) -> i32 {
        land(store, &Args::synth("land", &["p-001"], &[]))
    }

    /// The verb refuses what the hold refuses: a branch with work and no tree is
    /// not "nothing to land", and one of two repositories is not landed alone.
    #[test]
    fn wsp_land_leaves_no_roots_branch_behind_unsaid() {
        let (_env, store, one, two) = two_roots("verb-left");
        let second = checkout_dir(&two, "p-001");
        commit(&second, "work.txt");
        run(&two, &["worktree", "remove", &second.display().to_string()]);
        let before = (git(&one, &["rev-parse", "master"]), git(&two, &["rev-parse", "master"]));
        assert_eq!(land_verb(&store), 1, "level first tree, work on a branch with no tree");

        commit(&checkout_dir(&one, "p-001"), "a.txt");
        assert_eq!(land_verb(&store), 1, "work in both");
        assert_eq!((git(&one, &["rev-parse", "master"]), git(&two, &["rev-parse", "master"])), before);
    }

    #[test]
    fn wsp_land_refuses_uncommitted_files_in_the_tree_it_does_not_land() {
        let (_env, store, one, two) = two_roots("verb-dirty");
        let first = checkout_dir(&one, "p-001");
        std::fs::write(first.join("half.txt"), "half\n").unwrap();
        commit(&checkout_dir(&two, "p-001"), "work.txt");
        let before = git(&two, &["rev-parse", "master"]);
        assert!(other_trees(&store, "p-001", &first).iter().any(|t| same_dir(t, &first)));
        assert_eq!(land_verb(&store), 2);
        assert_eq!(git(&two, &["rev-parse", "master"]), before);

        std::fs::remove_file(first.join("half.txt")).unwrap();
        assert_eq!(land_verb(&store), 0);
        assert_ne!(git(&two, &["rev-parse", "master"]), before);
    }

    /// `wsp-1124`: the work is on the second root's branch and the first
    /// root's tree holds a file nobody committed. No commit is ready over it:
    /// the refusal names that tree and the file. A file the project declares
    /// in `## Artefacts` is passed over, as `wsp submit` passes it.
    #[test]
    fn no_ready_commit_over_uncommitted_files_in_the_other_roots_tree() {
        let (_env, store, one, two) = two_roots("ready-other-dirty");
        let first = checkout_dir(&one, "p-001");
        let second = checkout_dir(&two, "p-001");
        commit(&second, "work.txt");
        let head = git(&second, &["rev-parse", "HEAD"]).unwrap().trim().to_string();
        std::fs::write(first.join("half.txt"), "half\n").unwrap();

        let said = ready_from(&store, "p-001", &second).unwrap_err();
        assert!(said.contains(&util::contract(&first)) && said.contains("half.txt"), "{said}");
        assert!(said.contains(&util::contract(&second)), "names the tree the commit is in: {said}");

        std::fs::remove_file(first.join("half.txt")).unwrap();
        std::fs::write(first.join("shot.png"), "png\n").unwrap();
        let mut p = store.project("one").unwrap();
        p.body = "## Artefacts\n- `*.png` — the screenshots a check writes\n".into();
        store.save_project(&p).unwrap();
        assert_eq!(ready_from(&store, "p-001", &second).unwrap(), Some((head, "p-001".to_string())));
    }

    #[test]
    fn uncommitted_work_in_a_second_roots_tree_is_the_trees_to_answer_for() {
        let (_env, store, _one, two) = two_roots("second-dirty");
        let second = checkout_dir(&two, "p-001");
        std::fs::write(second.join("half.txt"), "half\n").unwrap();
        assert!(member_tree(&store, "p-001").is_some_and(|t| same_dir(&t, &second)));
    }

    /// One ready line names one commit, so work in both roots is refused at
    /// submit, at the rebase and at the hold, and neither trunk moves.
    #[test]
    fn work_in_two_roots_is_refused_and_neither_lands() {
        let (_env, store, one, two) = two_roots("both-roots");
        let first = checkout_dir(&one, "p-001");
        commit(&first, "a.txt");
        commit(&checkout_dir(&two, "p-001"), "b.txt");
        let before = (git(&one, &["rev-parse", "master"]), git(&two, &["rev-parse", "master"]));

        let said = ready_from(&store, "p-001", &first).unwrap_err();
        assert!(said.contains("more than one repository"), "{said}");
        assert!(matches!(rebase_ready(&store, "p-001"), Prepared::Refused(_)));
        assert!(matches!(land_verdict(&store, "p-001"), Verdict::Blocked(_)));
        assert_eq!((git(&one, &["rev-parse", "master"]), git(&two, &["rev-parse", "master"])), before);
    }

    #[test]
    fn a_second_roots_branch_with_no_tree_is_refused_and_not_nothing_to_land() {
        let (_env, store, one, two) = two_roots("no-tree");
        let second = checkout_dir(&two, "p-001");
        commit(&second, "work.txt");
        run(&two, &["worktree", "remove", &second.display().to_string()]);

        let said = ready_from(&store, "p-001", &checkout_dir(&one, "p-001")).unwrap_err();
        assert!(said.contains("has no tree there") && said.contains("worktree add"), "{said}");
        assert!(matches!(land_verdict(&store, "p-001"), Verdict::Blocked(_)));
        // And with no tree in either root.
        run(&one, &["worktree", "remove", &checkout_dir(&one, "p-001").display().to_string()]);
        assert!(ready_from(&store, "p-001", &one).is_err());
        assert!(matches!(land_verdict(&store, "p-001"), Verdict::Blocked(_)));
    }

    fn names(found: &[Stale]) -> Vec<&str> {
        found.iter().map(|s| s.task.as_str()).collect()
    }

    /// A tree with one commit in it, taken away again the way a person does it
    /// — leaving exactly what `remove` leaves and what nothing has ever looked
    /// at: the branch, with no directory.
    fn abandoned(dir: &Path, task: &str, land: bool) {
        let wt = checkout_dir(dir, task);
        ensure(dir, &wt, task, "master").unwrap();
        std::fs::write(wt.join(format!("{task}.txt")), "work\n").unwrap();
        run(&wt, &["add", "."]);
        run(&wt, &["commit", "--quiet", "-m", task]);
        if land {
            run(dir, &["merge", "--ff-only", "--quiet", task]);
        }
        run(dir, &["worktree", "remove", "--force", &wt.display().to_string()]);
    }

    fn stray_named<'a>(found: &'a [Stray], branch: &str) -> &'a Stray {
        found.iter().find(|s| s.branch == branch).unwrap_or_else(|| {
            panic!("{branch} was not among {:?}", found.iter().map(|s| &s.branch).collect::<Vec<_>>())
        })
    }

    /// The half of the leak `stale` cannot see, because it reads directories
    /// and this is a ref.
    ///
    /// `remove` keeps a branch git refuses to delete — that is the design, and
    /// it is what makes taking a tree recoverable — so `--sweep` and `--rm`
    /// have been *creating* this state since they existed, saying so once on
    /// stdout and never again. Seven had collected in `~/claude/wsp` by
    /// 2026-08-20 against eight live trees.
    #[test]
    fn a_branch_whose_tree_has_gone_is_seen_and_one_still_being_worked_in_is_not() {
        let (_env, dir) = scratch("strays");
        repo(&dir);

        let live = checkout_dir(&dir, "t-live");
        ensure(&dir, &live, "t-live", "master").unwrap();
        abandoned(&dir, "t-landed", true);
        abandoned(&dir, "t-holding", false);

        let found = strays(&dir, &all_ours);
        let seen: Vec<&str> = found.iter().map(|s| s.branch.as_str()).collect();
        assert_eq!(seen, vec!["t-holding", "t-landed"], "wrong branches named");
        // The trunk drops out by being a working tree, not by a special case.
        assert!(!seen.contains(&"master"), "the trunk's own branch was called abandoned");
        assert_eq!(stray_named(&found, "t-landed").commits, 0, "a landed branch is holding something");
        assert_eq!(stray_named(&found, "t-holding").commits, 1, "the unlanded work was not counted");
    }

    /// The two answers a sweep can give about a branch, and they are the two it
    /// already gives about a tree: take what the trunk has got, name what it
    /// has not.
    ///
    /// The second is the whole point of looking. A branch with commits on it
    /// and no tree is *work*, and until it was reported nothing in wsp
    /// mentioned it after the sweep that made it scrolled off the screen.
    #[test]
    fn the_sweep_takes_a_landed_branch_with_no_tree_and_names_one_still_holding_work() {
        let (_env, dir) = scratch("sweep-strays");
        repo(&dir);
        abandoned(&dir, "t-landed", true);
        abandoned(&dir, "t-holding", false);

        let out = sweep(&dir, &|_| false, &|_| false, &all_ours, &|_| None, false);
        assert_eq!(out.pruned, vec!["t-landed"], "the wrong branch was taken");
        assert_eq!(out.stranded.len(), 1, "the work was not named");
        assert_eq!(out.stranded[0].branch, "t-holding");
        assert_eq!(out.stranded[0].commits, 1);

        let left = git(&dir, &["branch", "--format=%(refname:short)"]).unwrap();
        assert!(!left.contains("t-landed"), "the landed branch is still here: {left}");
        assert!(left.contains("t-holding"), "the unlanded work was taken: {left}");
        assert!(
            git(&dir, &["cat-file", "-e", "t-holding^{commit}"]).is_some(),
            "the commits went with the ref"
        );
    }

    /// `-n` on a removing command has to be free, and this one destroys refs
    /// rather than directories — which is easier to do by accident and just as
    /// hard to undo without the name.
    #[test]
    fn a_dry_sweep_names_the_branch_it_would_take_and_leaves_it() {
        let (_env, dir) = scratch("sweep-strays-dry");
        repo(&dir);
        abandoned(&dir, "t-landed", true);

        let out = sweep(&dir, &|_| false, &|_| false, &all_ours, &|_| None, true);
        assert_eq!(out.pruned, vec!["t-landed"]);
        assert!(
            git(&dir, &["branch", "--format=%(refname:short)"]).unwrap().contains("t-landed"),
            "a dry run took the branch"
        );
    }

    /// The one thing standing between a removing verb and somebody's own work.
    ///
    /// A merged topic branch is indistinguishable from wsp's litter by every
    /// git question there is; the only difference is that wsp did not make it.
    /// Same refusal `finished` makes for an id the store has never heard of,
    /// and it matters more here: a sweep run against a store pointed somewhere
    /// else would otherwise read every branch in the repository as litter.
    #[test]
    fn a_branch_wsp_did_not_make_is_not_litter_however_landed_it_is() {
        let (_env, dir) = scratch("stranger");
        repo(&dir);
        abandoned(&dir, "t-landed", true);
        run(&dir, &["branch", "eds-experiment"]);

        let ours = |b: &str| match b == "t-landed" {
            true => Whose::Task,
            false => Whose::Stranger,
        };
        let out = sweep(&dir, &|_| false, &|_| false, &ours, &|_| None, false);
        assert_eq!(out.pruned, vec!["t-landed"]);
        assert!(
            git(&dir, &["branch", "--format=%(refname:short)"]).unwrap().contains("eds-experiment"),
            "a branch wsp did not make was swept"
        );
    }

    /// The expensive reading, and the reason the report carries a name rather
    /// than a count.
    ///
    /// `remove`'s own docs name this case and say they cannot repair it: a tree
    /// made before its task was renumbered is on a branch of the id it had
    /// then, and once the tree is gone `wsp checkout` under the *new* id cuts a
    /// fresh branch at the trunk tip — so telling a reader to run it is telling
    /// them to walk past their work. The line has to name the git command, and
    /// it has to name the id they know the task by, because nobody remembers
    /// the old one.
    #[test]
    fn a_branch_of_an_id_a_task_no_longer_has_says_which_task_it_is_and_how_to_reach_it() {
        let (_env, dir) = scratch("stray-renumbered");
        repo(&dir);
        abandoned(&dir, "old-3", false);

        let renamed = |b: &str| match b == "old-3" {
            true => Whose::Former("wsp-9".into()),
            false => Whose::Stranger,
        };
        let found = strays(&dir, &renamed);
        assert_eq!(found.len(), 1);
        let line = stranded_line(&found[0]);
        assert!(line.contains("old-3") && line.contains("wsp-9"), "both ids have to be in it: {line}");
        assert!(line.contains("git switch old-3"), "the only command that gets the work back: {line}");
        assert!(!line.contains("`wsp checkout old-3`"), "told to run the verb that cannot find it: {line}");

        // And it is not taken: the whole point is that these commits are the
        // ones nothing else can reach.
        let out = sweep(&dir, &|_| false, &|_| false, &renamed, &|_| None, false);
        assert!(out.pruned.is_empty(), "a branch holding unreachable work was taken");
        assert_eq!(out.stranded.len(), 1);
    }

    /// The interaction between the two halves of the renumbering story, pinned
    /// because they landed four hours apart and rest on one predicate.
    ///
    /// [`orphan`] names a former id's branch so that work is not walked past,
    /// and [`prune`] deletes a branch with no tree — and those are the *same*
    /// branches, because the tree a renumbered task's work was committed in was
    /// named after the old id and is exactly what gets swept. They do not
    /// collide, and not by luck: both ask `ahead(trunk, branch)`. A branch
    /// worth naming is one `branch -d` refuses; a branch `-d` takes is one
    /// [`orphan`] would have said nothing about.
    ///
    /// Asserted as both answers about one branch at one moment, because the
    /// claim is that they agree rather than that either is right on its own.
    /// Widen one side without the other and this is what breaks.
    #[test]
    fn a_former_ids_branch_is_named_while_it_holds_work_and_taken_once_it_does_not() {
        let (_env, dir) = scratch("orphan-vs-prune");
        repo(&dir);
        abandoned(&dir, "old-3", false);
        std::fs::write(Store::open().ids_path(), r#"{"old-3":"wsp-9"}"#).unwrap();
        let renamed = |b: &str| match b == "old-3" {
            true => Whose::Former("wsp-9".into()),
            false => Whose::Stranger,
        };

        // Holding: named by one, refused by the other.
        assert_eq!(orphan(&dir, "master", "wsp-9").map(|o| o.commits), Some(1));
        assert!(
            sweep(&dir, &|_| false, &|_| false, &renamed, &|_| None, false).pruned.is_empty(),
            "the branch `orphan` had just named as work was taken"
        );

        // Landed: nothing to carry forward, so nothing to say and nothing to
        // keep. The name is the only thing the removal costs.
        run(&dir, &["merge", "--ff-only", "--quiet", "old-3"]);
        assert!(orphan(&dir, "master", "wsp-9").is_none(), "a landed branch was offered as work");
        let out = sweep(&dir, &|_| false, &|_| false, &renamed, &|_| None, false);
        assert_eq!(out.pruned, vec!["old-3"], "a dead former id was left standing");
        assert!(dir.join("old-3.txt").exists(), "the work is not on the trunk");
    }

    /// What the store makes of a branch name, which is where the three readings
    /// come from.
    #[test]
    fn the_store_tells_a_task_from_an_id_it_used_to_have_from_a_name_it_never_knew() {
        let env = util::isolated("co-naming");
        let store = Store::open();
        store.ensure_dirs().unwrap();
        store.save_task(&crate::model::Task::new("live", "wsp-9")).unwrap();
        std::fs::write(store.ids_path(), r#"{"old-3":"wsp-9"}"#).unwrap();

        let whose = naming(&store);
        assert_eq!(whose("wsp-9"), Whose::Task);
        assert_eq!(whose("old-3"), Whose::Former("wsp-9".into()));
        assert_eq!(whose("eds-experiment"), Whose::Stranger);
        // A renumbering onto an id the store no longer holds is a stranger too,
        // rather than advice pointing at a task that is not there.
        std::fs::write(store.ids_path(), r#"{"old-3":"gone-1"}"#).unwrap();
        assert_eq!(naming(&store)("old-3"), Whose::Stranger);
        drop(env);
    }

    /// `git branch -d` compares against the HEAD of the directory it runs in,
    /// and `--sweep` is run by an agent standing in its own tree.
    ///
    /// So the question git was being asked was "is it merged into *my task
    /// branch*", which is the wrong branch in both directions: it refuses a
    /// branch the trunk has and this tree has not — safe, merely confusing —
    /// and it *deletes* one this tree merged and the trunk never saw. `remove`
    /// runs it from the trunk, so the ref that is destroyed and the commits
    /// that are kept are measured against the same branch the tree was judged
    /// against.
    #[test]
    fn a_branch_the_trunk_has_not_got_survives_a_removal_run_from_another_tree() {
        let (_env, dir) = scratch("remove-from-tree");
        repo(&dir);

        // One agent's work, committed and never landed.
        let theirs = checkout_dir(&dir, "t-theirs");
        ensure(&dir, &theirs, "t-theirs", "master").unwrap();
        std::fs::write(theirs.join("theirs.txt"), "theirs\n").unwrap();
        run(&theirs, &["add", "."]);
        run(&theirs, &["commit", "--quiet", "-m", "theirs"]);

        // Another agent, standing in its own tree, which has taken that work in.
        let mine = checkout_dir(&dir, "t-mine");
        ensure(&dir, &mine, "t-mine", "master").unwrap();
        run(&mine, &["merge", "--quiet", "--no-edit", "t-theirs"]);

        let out = remove(&mine, &theirs);
        assert_eq!(
            out.kept.as_deref(),
            Some("t-theirs"),
            "the branch was deleted against the wrong HEAD — the trunk has not got it"
        );
        assert!(
            git(&dir, &["rev-parse", "--verify", "--quiet", "refs/heads/t-theirs"]).is_some(),
            "the ref is gone and master never had the commit"
        );
    }

    /// Landing puts commits on the trunk and does nothing else to the tree it
    /// took them from.
    ///
    /// It used to remove it, which deleted its own caller's cwd the first time
    /// anybody ran it (robustness-047) and cost a fresh checkout and a cold
    /// `target/` every time work resumed on a task. So the tree is still there
    /// afterwards, still on its branch, and landing again from it is an ordinary
    /// thing to do rather than a rebuild.
    #[test]
    fn a_landed_tree_is_still_standing_and_lands_again() {
        let (_env, dir) = scratch("relanding");
        repo(&dir);
        let wt = checkout_dir(&dir, "t-6");
        ensure(&dir, &wt, "t-6", "master").unwrap();

        for n in ["one", "two"] {
            std::fs::write(wt.join(format!("{n}.txt")), n).unwrap();
            run(&wt, &["add", "."]);
            run(&wt, &["commit", "--quiet", "-m", n]);
            // What `land` does, and now the whole of it.
            git_ok(&wt, &["rebase", "master"]).unwrap();
            git_ok(&dir, &["merge", "--ff-only", "--quiet", "t-6"]).unwrap();

            assert!(wt.join(".git").exists(), "the tree did not survive landing {n}");
            assert!(!dirty(&wt), "landing left the tree it landed from dirty");
            assert!(ahead(&dir, "master", "t-6").is_empty(), "the branch is still ahead after landing");
            assert!(dir.join(format!("{n}.txt")).exists(), "{n} did not reach the trunk");
        }
    }

    /// The sweep is the acting half of the report, and it is narrower on
    /// purpose: only a closed task's tree goes, and only when nothing and
    /// nobody in it would be lost with it.
    #[test]
    fn the_sweep_takes_a_closed_tasks_tree_and_leaves_everything_it_cannot_prove() {
        let (_env, dir) = scratch("sweep");
        repo(&dir);

        // Four trees, one reason each to be here.
        for t in ["t-done", "t-open", "t-held", "t-messy"] {
            ensure(&dir, &checkout_dir(&dir, t), t, "master").unwrap();
        }
        std::fs::write(checkout_dir(&dir, "t-messy").join("draft.txt"), "not committed\n").unwrap();

        let closed = |id: &str| id != "t-open";
        let none_passed = |_: &str| false;
        let busy = |id: &str| (id == "t-held").then(|| "you are standing in it".to_string());

        // `-n` says the same thing and touches nothing, which is what makes the
        // first run of a removing command typeable.
        let looked = sweep(&dir, &closed, &none_passed, &all_ours, &busy, true);
        assert_eq!(looked.removed, ["t-done"], "the dry run named the wrong trees");
        assert!(checkout_dir(&dir, "t-done").join(".git").exists(), "-n removed a tree");

        let out = sweep(&dir, &closed, &none_passed, &all_ours, &busy, false);
        assert_eq!(out.removed, ["t-done"]);
        assert!(!checkout_dir(&dir, "t-done").exists(), "the finished tree is still here");
        for t in ["t-open", "t-held", "t-messy"] {
            assert!(checkout_dir(&dir, t).join(".git").exists(), "{t} was swept and should not have been");
        }
        let kept: Vec<&str> = out.kept.iter().map(|(t, _)| t.as_str()).collect();
        assert_eq!(kept, ["t-held", "t-messy"], "a skipped tree went unreported: {:?}", out.kept);
        assert!(out.kept[1].1.contains("uncommitted"), "the reason did not name the work at risk");
    }

    /// The whole of `Why::Landed`, as the one difference between two trees
    /// nothing else can tell apart. Both are clean, both are level with the
    /// trunk, and the git question gives the same answer about each; the only
    /// thing between them is that a worklist has passed the group one of them
    /// was in. The named one goes and the other is reported forever, which is
    /// what "narrower than `Idle`, not broader" means when it is arithmetic.
    #[test]
    fn a_tree_a_worklist_has_passed_is_swept_and_the_one_beside_it_is_not() {
        let (_env, dir) = scratch("landed");
        repo(&dir);
        for t in ["t-passed", "t-fresh"] {
            ensure(&dir, &checkout_dir(&dir, t), t, "master").unwrap();
        }
        let never_closed = |_: &str| false;
        let passed = |id: &str| id == "t-passed";

        let found = stale(&dir, &never_closed, &passed);
        assert_eq!(names(&found), ["t-fresh", "t-passed"], "both trees are finished with");
        assert_eq!(found[0].why, Why::Idle, "the tree nothing knows anything about");
        assert_eq!(found[1].why, Why::Landed, "and the one a worklist has evidence about");
        assert!(found[1].note.contains("passed the group"), "the reason did not say what the evidence is");

        let out = sweep(&dir, &never_closed, &passed, &all_ours, &|_| None, false);
        assert_eq!(out.removed, ["t-passed"]);
        assert!(checkout_dir(&dir, "t-fresh").join(".git").exists(), "an idle tree was swept on a guess");
    }

    /// The conflation the whole predicate is written against, with the
    /// destructive end pointed at it. `ahead()` asked about a branch that does
    /// not exist answers the same empty list as one that has landed, so a sweep
    /// that guessed the branch from the task id would take the tree of a task
    /// renumbered mid-run and leave its commits on a branch nobody looks for.
    /// The tree names its own branch instead, so the work holds the tree.
    #[test]
    fn a_passed_member_whose_work_is_not_on_the_trunk_keeps_its_tree() {
        let (_env, dir) = scratch("landed-ahead");
        repo(&dir);
        // The tree an agent left after committing under the id it had then.
        let wt = checkout_dir(&dir, "old-3");
        ensure(&dir, &wt, "old-3", "master").unwrap();
        std::fs::write(wt.join("mine.txt"), "mine\n").unwrap();
        run(&wt, &["add", "."]);
        run(&wt, &["commit", "--quiet", "-m", "unlanded"]);

        // The worklist names the task by the id it has now, and the barrier has
        // passed the group. Nothing about that makes the work landed.
        let members = [Passed {
            task: "wsp-9".into(),
            trunk: dir.clone(),
            trunk_branch: "master".into(),
        }];
        std::fs::write(Store::open().ids_path(), r#"{"old-3":"wsp-9"}"#).unwrap();

        let out = sweep_passed(&members, &|_| false, &|_, _| None, false);
        assert!(out.removed.is_empty(), "a tree holding unlanded work was swept");
        assert_eq!(out.kept.len(), 1);
        assert!(out.kept[0].1.contains("that master has not got"), "the reason did not name the work: {:?}", out.kept);
        assert!(wt.join("mine.txt").exists(), "the work is gone");
    }

    /// The same conflation, with `land` on the end of it rather than a sweep —
    /// `worklist-025`, found by driving it: an inbox task takes a tree, commits,
    /// is filed with `wsp mv` and renumbered, and `wsp land` printed `nothing to
    /// land`, exited 0 and left the work on the branch.
    ///
    /// Asserted as the two answers themselves, because the difference between
    /// them is the whole defect: the id says landed and the tree says one
    /// commit outstanding, about the same work at the same moment.
    #[test]
    fn landing_a_renumbered_task_reads_the_branch_off_the_tree_and_not_off_the_id() {
        let (_env, dir) = scratch("land-renumbered");
        repo(&dir);
        // The tree an agent took and committed in under the id it had then.
        let wt = checkout_dir(&dir, "inbox-001");
        ensure(&dir, &wt, "inbox-001", "master").unwrap();
        std::fs::write(wt.join("work.txt"), "mine\n").unwrap();
        run(&wt, &["add", "."]);
        run(&wt, &["commit", "--quiet", "-m", "the work"]);
        std::fs::write(Store::open().ids_path(), r#"{"inbox-001":"proj-001"}"#).unwrap();

        // `land` resolves the tree by the new id and finds the old one, which is
        // the half that already worked.
        let w = pick(vec![dir.clone()], "proj-001").expect("the renumbered tree");
        assert!(w.dir.ends_with("inbox-001"), "the tree was not resolved through the renaming: {:?}", w.dir);

        assert!(
            ahead(&w.repo, &w.branch, &w.task).is_empty(),
            "the id names a branch that exists, so this test proves nothing"
        );
        let on = w.on().expect("the tree names its own branch");
        assert_eq!(on, "inbox-001");
        assert_eq!(ahead(&w.repo, &w.branch, &on).len(), 1, "the work the id reported as landed");

        // And the rest of what `land` does, driven with that name: the trunk
        // fast-forwards onto the branch the tree is really on.
        git_ok(&wt, &["rebase", &w.branch]).unwrap();
        git_ok(&w.trunk, &["merge", "--ff-only", "--quiet", &on]).unwrap();
        assert!(dir.join("work.txt").exists(), "the work still did not reach the trunk");
    }

    /// The other end of the same fault, and the more expensive one: `remove`
    /// deleted `git branch -d <task>`, which for a renumbered task is a name no
    /// branch has. So a tree went, the branch it was on stayed under the old
    /// name with nothing pointing at it — [`checkout_dir`] only finds an old id
    /// while its *directory* stands — and the next `wsp checkout` cut a fresh
    /// branch at the trunk tip. The commits were still in the repository and
    /// unreachable through wsp, which is exactly what [`discard`] declines to
    /// refuse on the strength of the branch bringing them back.
    #[test]
    fn ending_a_renumbered_tasks_work_names_the_branch_the_tree_was_really_on() {
        let (_env, dir) = scratch("discard-renumbered");
        repo(&dir);
        let wt = checkout_dir(&dir, "inbox-002");
        ensure(&dir, &wt, "inbox-002", "master").unwrap();
        std::fs::write(wt.join("unlanded.txt"), "mine\n").unwrap();
        run(&wt, &["add", "."]);
        run(&wt, &["commit", "--quiet", "-m", "never landed"]);
        std::fs::write(Store::open().ids_path(), r#"{"inbox-002":"proj-002"}"#).unwrap();

        match discard(vec![dir.clone()], "proj-002", &|_| None) {
            Tree::Removed { kept, .. } => assert_eq!(
                kept.as_deref(),
                Some("inbox-002"),
                "the branch holding the work was not named, so nobody can get it back"
            ),
            other => panic!("{}", named(&other)),
        }
        assert!(
            git(&dir, &["rev-parse", "--verify", "--quiet", "refs/heads/inbox-002"]).is_some(),
            "the branch went and took the only copy of the work with it"
        );

        // And the same tree once its work is on the trunk: the branch goes with
        // the directory, rather than being reported as kept forever under a
        // name that never existed.
        ensure(&dir, &wt, "inbox-002", "master").unwrap();
        git_ok(&dir, &["merge", "--ff-only", "--quiet", "inbox-002"]).unwrap();
        match discard(vec![dir.clone()], "proj-002", &|_| None) {
            Tree::Removed { kept, .. } => assert_eq!(kept, None, "a landed branch was kept: {kept:?}"),
            other => panic!("{}", named(&other)),
        }
        assert!(
            git(&dir, &["rev-parse", "--verify", "--quiet", "refs/heads/inbox-002"]).is_none(),
            "the branch outlived work that is on the trunk"
        );
    }

    /// `-n` on `--rm` is only worth having if it is a promise, so the promise
    /// is what is asserted: [`foresee`] and [`remove`] are asked about the same
    /// tree, in that order, and have to agree on both facts a removal reports.
    ///
    /// Both branches of the interesting one. A tree holding commits the trunk
    /// has not got keeps its branch; the same tree after those commits land
    /// does not — and the prediction has to turn over with it, because a dry
    /// run that always said "kept" would be right often enough to be trusted
    /// and wrong on the run that mattered.
    ///
    /// The branch is read off the *tree* and not from the task's id, which is
    /// the trap [`remove`] was fixed for: this tree is on `inbox-004` while the
    /// store calls the task `proj-004`, so a prediction taking the name from
    /// the task would ask [`ahead`] about a branch that does not exist and
    /// answer the same empty list a landed one gives.
    #[test]
    fn what_a_dry_run_of_rm_says_is_what_the_removal_then_does() {
        let (_env, dir) = scratch("foresee");
        repo(&dir);
        let wt = checkout_dir(&dir, "inbox-004");
        ensure(&dir, &wt, "inbox-004", "master").unwrap();
        std::fs::write(wt.join("unlanded.txt"), "mine
").unwrap();
        run(&wt, &["add", "."]);
        run(&wt, &["commit", "--quiet", "-m", "never landed"]);
        std::fs::write(Store::open().ids_path(), r#"{"inbox-004":"proj-004"}"#).unwrap();

        let said = foresee(&dir, &wt, "master");
        assert!(said.existed, "the tree it is standing in front of was not seen");
        assert_eq!(said.kept.as_deref(), Some("inbox-004"), "the branch holding the work was not named");
        assert!(wt.join("unlanded.txt").exists(), "a dry run removed the tree");

        let did = remove(&dir, &wt);
        assert_eq!((did.existed, did.kept), (said.existed, said.kept), "the removal disagreed with the preview");

        // The same tree again, with its work on the trunk: nothing to keep.
        git_ok(&dir, &["merge", "--ff-only", "--quiet", "inbox-004"]).unwrap();
        ensure(&dir, &wt, "inbox-004", "master").unwrap();
        let said = foresee(&dir, &wt, "master");
        assert_eq!(said.kept, None, "a branch with nothing on it was predicted kept");
        assert_eq!(remove(&dir, &wt).kept, said.kept, "the removal disagreed with the preview");
    }

    /// `worklist-027`, the third and last of the renumbering conflations, and
    /// the only one that is not a bug being fixed. A task takes a tree under
    /// one id, commits, is renumbered, and the tree is swept: the commits are
    /// on a branch of the old id, [`checkout_dir`] finds an old id only while
    /// its *directory* stands, and reopening the task cuts a fresh branch at
    /// the trunk tip. Both halves are asserted here because both are chosen —
    /// **the branch is not adopted**, and it is **not left unmentioned**. See
    /// [`orphan`] for why, and for the two seats that decided it independently.
    #[test]
    fn reopening_a_renumbered_task_whose_tree_went_names_the_branch_holding_its_work() {
        let (_env, dir) = scratch("orphan-branch");
        repo(&dir);
        let wt = checkout_dir(&dir, "inbox-003");
        ensure(&dir, &wt, "inbox-003", "master").unwrap();
        std::fs::write(wt.join("unlanded.txt"), "mine\n").unwrap();
        run(&wt, &["add", "."]);
        run(&wt, &["commit", "--quiet", "-m", "never landed"]);
        std::fs::write(Store::open().ids_path(), r#"{"inbox-003":"proj-003"}"#).unwrap();

        // The tree goes and the branch stays, which is `worklist-025`'s half.
        assert_eq!(remove(&dir, &wt).kept.as_deref(), Some("inbox-003"), "the branch went with the tree");

        // Reopening under the new id. A fresh branch at the trunk tip, and the
        // work not in it: this is the loss, and it is deliberate — a task
        // refiled because its first attempt was wrong is a common reason to
        // renumber, so the old branch is quite likely work somebody abandoned.
        let fresh = checkout_dir(&dir, "proj-003");
        let made = ensure(&dir, &fresh, "proj-003", "master").unwrap();
        assert!(made.fresh, "the tree was not new");
        assert!(!fresh.join("unlanded.txt").exists(), "the abandoned branch was adopted");
        assert_eq!(trunk_branch(&fresh).as_deref(), Some("proj-003"), "the tree is not on the new id's branch");

        // And the finding that turns an invisible loss into a visible choice.
        let o = made.orphan.expect("the branch holding the only copy of the work was not named");
        assert_eq!(o.branch, "inbox-003");
        assert_eq!(o.commits, 1);

        // Nothing to say once that work is on the trunk. A line printed for
        // every renumbered task is a line a reader learns to skip, including
        // on the checkouts where it is the whole point.
        let _ = remove(&dir, &fresh);
        git_ok(&dir, &["merge", "--ff-only", "--quiet", "inbox-003"]).unwrap();
        let made = ensure(&dir, &checkout_dir(&dir, "proj-003"), "proj-003", "master").unwrap();
        assert!(made.orphan.is_none(), "a landed branch was reported as work nobody is looking at");
    }

    /// The two refusals a barrier may not talk its way past, and the reason
    /// each is there. Uncommitted work is the one thing here that does not come
    /// back, so it stops the removal however good the evidence is. An agent
    /// still holding its claim is an agent still in the room, so its tree is
    /// **named with the verb that ends the work** rather than taken out from
    /// under it — a half-done ending is what this whole seam exists to stop.
    #[test]
    fn the_sweep_a_passed_group_licenses_still_refuses_work_and_still_refuses_a_claim() {
        let (_env, dir) = scratch("landed-refusals");
        repo(&dir);
        for t in ["t-messy", "t-claimed", "t-clear"] {
            ensure(&dir, &checkout_dir(&dir, t), t, "master").unwrap();
        }
        std::fs::write(checkout_dir(&dir, "t-messy").join("draft.txt"), "not committed\n").unwrap();

        let members: Vec<Passed> = ["t-messy", "t-claimed", "t-clear"]
            .iter()
            .map(|t| Passed { task: (*t).into(), trunk: dir.clone(), trunk_branch: "master".into() })
            .collect();
        let busy = |task: &str, _: &Path| {
            (task == "t-claimed").then(|| format!("still claimed — {} ends it", despawn_hint(task)))
        };

        let out = sweep_passed(&members, &|_| false, &busy, false);
        assert_eq!(out.removed, ["t-clear"], "the wrong trees went: {:?}", out.removed);
        let kept: Vec<&str> = out.kept.iter().map(|(t, _)| t.as_str()).collect();
        assert_eq!(kept, ["t-messy", "t-claimed"]);
        assert!(out.kept[0].1.contains("uncommitted"), "the work at risk was not named");
        assert!(out.kept[1].1.contains("`wsp despawn t-claimed`"), "the ending to run was not named: {:?}", out.kept[1]);
        assert!(checkout_dir(&dir, "t-messy").join("draft.txt").exists(), "unsaved work was destroyed");
    }

    /// A member with no tree is the ordinary case and not a finding: most of a
    /// passed group took a checkout that an earlier barrier already swept, or
    /// never took one at all.
    #[test]
    fn a_passed_member_with_no_tree_is_silent_rather_than_reported() {
        let (_env, dir) = scratch("landed-absent");
        repo(&dir);
        let members = [Passed { task: "t-never".into(), trunk: dir.clone(), trunk_branch: "master".into() }];
        let out = sweep_passed(&members, &|_| false, &|_, _| None, false);
        assert!(out.removed.is_empty() && out.kept.is_empty(), "a member that never had a tree was reported");
    }

    /// A swept tree is recoverable and an unswept one has to be: the branch
    /// outlives the directory, so a task reopened after its tree went finds its
    /// commits again — and the branch is only kept when it holds some.
    #[test]
    fn the_sweep_keeps_the_branch_when_it_still_holds_work() {
        let (_env, dir) = scratch("sweep-branch");
        repo(&dir);
        let wt = checkout_dir(&dir, "t-7");
        ensure(&dir, &wt, "t-7", "master").unwrap();
        std::fs::write(wt.join("unlanded.txt"), "mine\n").unwrap();
        run(&wt, &["add", "."]);
        run(&wt, &["commit", "--quiet", "-m", "never landed"]);

        let out = sweep(&dir, &|_| true, &|_| false, &all_ours, &|_| None, false);
        assert_eq!(out.removed, ["t-7"]);
        assert_eq!(out.branches, ["t-7"], "the branch went with the tree, and the commit with it");

        ensure(&dir, &wt, "t-7", "master").unwrap();
        assert!(wt.join("unlanded.txt").exists(), "reopening the task did not get the work back");
    }

    /// The other end of that seam, and the whole of robustness-076: ending the
    /// work takes the tree away, and says so in a way that can be told from
    /// having done nothing.
    ///
    /// Three answers rather than a boolean, because the leak was never a
    /// missing removal — it was three commands where only the first was a verb
    /// anybody ran, and steps that reported success they had not achieved. A
    /// `despawn` that prints "removed" over a tree still on disk is worse than
    /// one that never touched it.
    #[test]
    fn ending_the_work_takes_the_tree_and_says_which_of_the_three_it_did() {
        let (_env, dir) = scratch("discard");
        repo(&dir);
        let nobody = |_: &Path| None;

        // Nothing to remove is its own answer, and it is the common one: most
        // endings are of work that never took a checkout.
        assert!(matches!(discard(vec![dir.clone()], "t-none", &nobody), Tree::Absent));

        let wt = checkout_dir(&dir, "t-1");
        ensure(&dir, &wt, "t-1", "master").unwrap();
        match discard(vec![dir.clone()], "t-1", &nobody) {
            Tree::Removed { kept, .. } => assert!(kept.is_none(), "a branch level with the trunk was kept: {kept:?}"),
            other => panic!("an idle tree survived the ending: {}", named(&other)),
        }
        assert!(!wt.exists(), "the directory is still there after a Removed");
    }

    /// The two refusals, and they are `--rm`'s rather than the sweep's.
    ///
    /// Uncommitted work is the one thing removing a tree destroys for good, so
    /// it stops this and the reason names the command that overrides it.
    /// Somebody standing in the tree stops it too — two agents in one tree is
    /// ordinary here, and the second one must not have the floor taken out from
    /// under it because the first was despawned.
    #[test]
    fn a_tree_with_work_in_it_or_somebody_in_it_is_kept_and_the_reason_says_which() {
        let (_env, dir) = scratch("discard-kept");
        repo(&dir);

        let wt = checkout_dir(&dir, "t-2");
        ensure(&dir, &wt, "t-2", "master").unwrap();
        std::fs::write(wt.join("half-done.txt"), "not committed\n").unwrap();
        match discard(vec![dir.clone()], "t-2", &|_| None) {
            Tree::Kept { why, .. } => {
                assert!(why.contains("uncommitted"), "the reason did not name the work at risk: {why}");
                assert!(why.contains("--force"), "and gave no way through: {why}");
            }
            other => panic!("uncommitted work was thrown away: {}", named(&other)),
        }
        assert!(wt.join("half-done.txt").exists(), "the file went anyway");

        // Committed, so nothing is at risk — and it still stays, because
        // somebody is in it. The closure is asked about the tree that was
        // found, which is what lets the caller answer for a path it never
        // computed itself.
        run(&wt, &["add", "."]);
        run(&wt, &["commit", "--quiet", "-m", "done"]);
        let occupied = |d: &Path| {
            assert!(d.ends_with("t-2"), "asked about the wrong tree: {d:?}");
            Some("w9:p1 is standing in it".into())
        };
        match discard(vec![dir.clone()], "t-2", &occupied) {
            Tree::Kept { why, .. } => assert!(why.contains("w9:p1"), "the reason did not name who: {why}"),
            other => panic!("a tree was removed from under somebody: {}", named(&other)),
        }
        assert!(wt.exists());
    }

    /// A tree removed with commits the trunk has not got is recoverable, and the
    /// caller is told so — the branch outlives the directory, which is what
    /// makes ending a piece of work cheap to undo. Same guarantee [`sweep`]
    /// gives, asserted here because `despawn` reaches it by a different route.
    #[test]
    fn ending_the_work_keeps_the_branch_when_it_still_holds_commits() {
        let (_env, dir) = scratch("discard-branch");
        repo(&dir);
        let wt = checkout_dir(&dir, "t-3");
        ensure(&dir, &wt, "t-3", "master").unwrap();
        std::fs::write(wt.join("unlanded.txt"), "mine\n").unwrap();
        run(&wt, &["add", "."]);
        run(&wt, &["commit", "--quiet", "-m", "never landed"]);

        match discard(vec![dir.clone()], "t-3", &|_| None) {
            Tree::Removed { kept, .. } => assert_eq!(kept.as_deref(), Some("t-3"), "the commits were not recoverable"),
            other => panic!("{}", named(&other)),
        }
        ensure(&dir, &wt, "t-3", "master").unwrap();
        assert!(wt.join("unlanded.txt").exists(), "reopening the task did not get the work back");
    }

    /// **`compound-120`**, proved the way the barrier asked for it: not a unit
    /// test standing in for a backend, a real one. `Occupied::now` used to ask
    /// `backend::panes()` and nothing else, so a compound seat standing in a
    /// tree was invisible to it and the tree read as empty — exactly the same
    /// bug `compound-111` fixed in `despawn`'s tree check, in a second copy.
    #[test]
    fn a_compound_seat_standing_in_a_tree_keeps_it_from_a_sweep() {
        let (_env, dir) = scratch("occupied-compound");
        repo(&dir);
        let wt = checkout_dir(&dir, "t-9");
        ensure(&dir, &wt, "t-9", "master").unwrap();

        let store = Store::open();
        assert!(Occupied::now(&store).of("t-9", &wt).is_none(), "an empty tree was reported occupied");

        let compound = crate::place_compound::Compound::new();
        let seat = compound
            .open(&crate::place::Order { cwd: Some(wt.display().to_string()), ..Default::default() })
            .unwrap();
        // The seat is a real `compound-sup` holding a pty; without this it
        // outlives the temp tree and the test leaks one per run.
        let _stops = crate::place_compound::StopsOnDrop::new(seat.clone());

        let why = Occupied::now(&store)
            .of("t-9", &wt)
            .expect("a compound seat standing in the tree was not seen — the backend-only bug this row fixed");
        assert!(why.contains(seat.as_str()), "the reason did not name the seat standing there: {why}");
    }

    /// Which of the three came back, for a panic message that names it.
    fn named(t: &Tree) -> String {
        match t {
            Tree::Absent => "Absent — no tree was found at all".into(),
            Tree::Removed { path, .. } => format!("Removed {path}"),
            Tree::Kept { path, why } => format!("Kept {path} — {why}"),
        }
    }

    /// The seam `spawn` opens a workspace through. A task gets a tree; a root
    /// that is not a repository gets nothing and the caller opens the root, so
    /// spawning into a project that is not under git goes on working.
    #[test]
    fn a_spawn_onto_a_task_is_given_a_tree_and_a_spawn_into_nothing_is_not() {
        let (env, dir) = scratch("spawn");
        repo(&dir);
        let root = dir.display().to_string();

        let store = Store::open();
        let placed = tree_for(&store, &root, "t-5").expect("a task in a repository gets a tree");
        assert!(placed.ends_with(".worktrees/t-5"), "opened somewhere else: {placed}");
        assert!(checkout_dir(&dir, "t-5").join(".git").exists(), "the path is not a checkout");

        let bare = env.path("bare");
        std::fs::create_dir_all(&bare).unwrap();
        assert_eq!(tree_for(&store, &bare.display().to_string(), "t-5"), None, "a directory git does not know");
    }

    /// compound-react-140 d1: a row's tree is cut from the remote's head where
    /// the local trunk is behind it; a trunk with commits of its own,
    /// uncommitted changes in the way, or no remote to reach, is cut from as it
    /// is and the row's log says which.
    #[test]
    fn a_rows_tree_is_cut_from_the_fetched_trunk_and_the_log_says_why_when_it_is_not() {
        let (env, dir) = scratch("freshen");
        repo(&dir);
        let store = Store::open();
        let root = dir.display().to_string();
        let head = |d: &Path, r: &str| git(d, &["rev-parse", r]).unwrap().trim().to_string();
        let start = |id: &str| {
            store.save_task(&crate::model::Task::new("a task", id)).unwrap();
            tree_for(&store, &root, id).expect("the row starts");
            let log = store.find_task(id).unwrap().section("Log").unwrap_or_default().to_string();
            (head(&checkout_dir(&dir, id), "HEAD"), log)
        };
        let commit = |d: &Path, file: &str| {
            std::fs::write(d.join(file), "x\n").unwrap();
            run(d, &["add", file]);
            run(d, &["commit", "--quiet", "-m", file]);
        };

        let (at, log) = start("t-noremote");
        assert_eq!(at, head(&dir, "master"));
        assert!(log.contains("there is no remote origin to fetch"), "{log}");

        let (origin, other) = (env.path("origin.git"), env.path("other"));
        run(&dir, &["clone", "--quiet", "--bare", &root, &origin.display().to_string()]);
        run(&dir, &["remote", "add", "origin", &origin.display().to_string()]);
        run(&dir, &["clone", "--quiet", &origin.display().to_string(), &other.display().to_string()]);
        commit(&other, "theirs.txt");
        run(&other, &["push", "--quiet", "origin", "HEAD:master"]);

        let (at, log) = start("t-behind");
        assert_eq!(at, head(&other, "HEAD"), "cut from the stale trunk: {log}");
        assert_eq!(head(&dir, "master"), at, "the local trunk was not fast-forwarded");
        assert!(dir.join("theirs.txt").exists(), "the trunk checkout did not follow");
        assert!(!log.contains("tree cut from local"), "{log}");

        // d1: an uncommitted edit the fast-forward would overwrite stops it, and
        // stays as it was, even where the config asks git to stash it.
        run(&dir, &["config", "merge.autostash", "true"]);
        commit(&other, "kept.txt");
        run(&other, &["push", "--quiet", "origin", "HEAD:master"]);
        std::fs::write(dir.join("kept.txt"), "in progress\n").unwrap();
        let before = head(&dir, "master");
        let (at, log) = start("t-dirty");
        assert_eq!((at, head(&dir, "master")), (before.clone(), before), "not cut from the local trunk");
        assert_eq!(std::fs::read_to_string(dir.join("kept.txt")).unwrap(), "in progress\n", "the checkout was touched");
        assert_eq!(git(&dir, &["stash", "list"]).unwrap(), "", "the work was stashed");
        assert!(log.contains("uncommitted changes in its checkout stop the fast-forward to origin/master"), "{log}");
        run(&dir, &["checkout", "--quiet", "kept.txt"]);

        commit(&other, "more.txt");
        run(&other, &["push", "--quiet", "origin", "HEAD:master"]);
        commit(&dir, "mine.txt");
        let mine = head(&dir, "master");
        let (at, log) = start("t-diverged");
        assert_eq!((at, head(&dir, "master")), (mine.clone(), mine.clone()), "the trunk was rewritten");
        assert!(log.contains("it has 1 commit that origin/master lacks"), "{log}");

        run(&dir, &["remote", "set-url", "origin", &env.path("gone.git").display().to_string()]);
        let (at, log) = start("t-offline");
        assert_eq!(at, mine);
        assert!(log.contains("master could not be fetched from origin"), "{log}");
    }

    /// `overlap` asks this about every pane backend reports, so it has to be a
    /// path rule and it has to get the trunk case right: a worktree nested under
    /// the root is *not* inside the trunk, however much the prefix says so.
    #[test]
    fn a_worktree_under_the_root_is_a_tree_of_its_own() {
        // Paths only, and it still needs a store of its own: `checkout_dir`
        // asks one which ids `t-1` used to have.
        let _env = util::isolated("co-worktree-of");
        let root = Path::new("/Users/x/claude/wsp");
        assert_eq!(worktree_of(root), None, "the trunk is not a worktree");
        assert_eq!(worktree_of(&root.join("src/main.rs")), None);
        assert_eq!(
            worktree_of(&checkout_dir(root, "t-1").join("src/main.rs")),
            Some(checkout_dir(root, "t-1")),
            "a path inside a tree did not resolve to it"
        );
        assert_ne!(
            worktree_of(&checkout_dir(root, "t-1")),
            worktree_of(&checkout_dir(root, "t-2")),
            "two agents' trees read as one"
        );
        // `.worktrees` with nothing under it is the directory itself, and
        // belongs to no tree.
        assert_eq!(worktree_of(&root.join(WORKTREES)), None);
    }

    /// The trunk is where the review reads, so both verbs have to find it from
    /// inside a worktree as readily as from the trunk itself.
    #[test]
    fn the_trunk_is_found_from_inside_a_worktree() {
        let (_env, dir) = scratch("trunk");
        repo(&dir);
        let wt = checkout_dir(&dir, "t-4");
        ensure(&dir, &wt, "t-4", "master").unwrap();
        assert_eq!(trunk(&wt).map(|p| util::real(&p.display().to_string())), Some(util::real(&dir.display().to_string())));
        assert_eq!(trunk_branch(&dir).as_deref(), Some("master"));
        assert_eq!(trunk_branch(&wt).as_deref(), Some("t-4"), "a tree is on its own branch");
    }

    /// Commit through a private index, the way `wsp commit-help` step 1
    /// mandates, and leave the shared one behind — the state this whole
    /// diagnosis exists for.
    fn commit_behind_the_shared_index(dir: &Path, file: &str, body: &str, msg: &str) {
        let idx = dir.join("private-index");
        std::fs::write(dir.join(file), body).unwrap();
        for args in [
            vec!["read-tree", "HEAD"],
            vec!["add", file],
            vec!["commit", "--quiet", "-m", msg],
        ] {
            let out = Command::new("git")
                .arg("-C")
                .arg(dir)
                .args(&args)
                .env("GIT_INDEX_FILE", &idx)
                .env("GIT_AUTHOR_NAME", "t")
                .env("GIT_AUTHOR_EMAIL", "t@t")
                .env("GIT_COMMITTER_NAME", "t")
                .env("GIT_COMMITTER_EMAIL", "t@t")
                .output()
                .unwrap();
            assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
        }
        std::fs::remove_file(&idx).unwrap();
    }

    /// The sentence that misled two agents in one hour, asserted as a fact
    /// about git rather than as a claim about wsp: the tree is dirty, and
    /// there is nothing in it to commit.
    #[test]
    fn a_tree_a_commit_left_behind_its_index_reads_as_dirty_with_nothing_to_commit() {
        let (_env, dir) = scratch("stale-index");
        repo(&dir);
        commit_behind_the_shared_index(&dir, "kept.txt", "two\n", "second");

        assert!(dirty(&dir), "`git status` is expected to show this — it shows MM");
        assert!(index_only(&dir), "the files match HEAD and only the index does not");
        assert!(!untracked(&dir), "nothing untracked, so nothing here is work to commit");

        // And the fix named in the message, which is the claim that has to
        // hold: it clears the index and touches no file.
        let before = std::fs::read_to_string(dir.join("kept.txt")).unwrap();
        run(&dir, &["reset", "--quiet"]);
        assert_eq!(std::fs::read_to_string(dir.join("kept.txt")).unwrap(), before);
        assert!(!dirty(&dir), "a bare reset did not settle it");
    }

    /// The other half of the same predicate: ordinary uncommitted work must go
    /// on reading as uncommitted work, or the diagnosis would swallow the
    /// refusal it was added beside.
    #[test]
    fn ordinary_uncommitted_work_is_not_mistaken_for_a_stale_index() {
        let (_env, dir) = scratch("real-dirt");
        repo(&dir);

        std::fs::write(dir.join("kept.txt"), "edited\n").unwrap();
        assert!(dirty(&dir));
        assert!(!index_only(&dir), "an edited file is a change to the working tree");

        std::fs::write(dir.join("kept.txt"), "one\n").unwrap();
        std::fs::write(dir.join("new.txt"), "new\n").unwrap();
        assert!(dirty(&dir));
        assert!(untracked(&dir), "a new file is work somebody has to commit");
        assert!(!index_only(&dir), "and the index has nothing to do with it");

        // Both at once is the case the two questions are asked separately for:
        // the index is a commit behind *and* there is a file to commit, so
        // `land` owes the ordinary refusal and not the diagnosis.
        commit_behind_the_shared_index(&dir, "kept.txt", "two\n", "second");
        assert!(index_only(&dir), "an untracked file is not a change to a tracked one");
        assert!(untracked(&dir), "…and it is still sitting there");
    }

    /// The refusal itself, end to end: the trunk's index alone stops the
    /// fast-forward, and the working tree it names is untouched throughout.
    #[test]
    fn a_stale_trunk_index_is_the_whole_of_what_refuses_the_fast_forward() {
        let (_env, dir) = scratch("ff-index");
        repo(&dir);
        commit_behind_the_shared_index(&dir, "kept.txt", "two\n", "second");

        let wt = checkout_dir(&dir, "t-5");
        ensure(&dir, &wt, "t-5", "master").unwrap();
        std::fs::write(wt.join("kept.txt"), "three\n").unwrap();
        run(&wt, &["add", "kept.txt"]);
        run(&wt, &["commit", "--quiet", "-m", "third"]);

        let refused = git_ok(&dir, &["merge", "--ff-only", "--quiet", "t-5"]).unwrap_err();
        assert!(
            refused.contains("local changes"),
            "git's wording is what the added line answers, and it changed: {refused}"
        );
        assert!(index_only(&dir), "…and there are none — this is the index");

        run(&dir, &["reset", "--quiet"]);
        git_ok(&dir, &["merge", "--ff-only", "--quiet", "t-5"]).expect("a bare reset was not the fix");
        assert_eq!(std::fs::read_to_string(dir.join("kept.txt")).unwrap(), "three\n");
    }

    /// `wsp-305`: closing a row takes its tree, and its legs', when the work is
    /// on the trunk — and nothing else's.
    #[test]
    fn closing_a_row_takes_its_landed_tree_and_its_legs_and_leaves_its_neighbour() {
        let env = util::isolated("co-closed");
        let dir = lane(&env, "p", "p-001");
        for t in ["p-001", "p-001.a", "p-002"] {
            ensure(&dir, &checkout_dir(&dir, t), t, "master").unwrap();
        }
        let store = Store::open();

        let out = sweep_closed(&store, &["p-001".to_string()], false);
        assert_eq!(out.removed, ["p-001", "p-001.a"], "kept: {:?}", out.kept);
        assert!(out.branches.is_empty() && out.kept.is_empty());
        assert!(!checkout_dir(&dir, "p-001").exists() && !checkout_dir(&dir, "p-001.a").exists());
        assert!(git(&dir, &["rev-parse", "--verify", "--quiet", "refs/heads/p-001"]).is_none(), "the branch outlived its tree");
        assert!(checkout_dir(&dir, "p-002").join(".git").exists(), "a neighbour's tree went with it");
        assert!(sweep_closed(&store, &["p-001".to_string()], false).removed.is_empty(), "a second close found something");
    }

    /// Narrower than `--sweep`: a closed row whose branch holds work the trunk
    /// has not got, or whose tree holds uncommitted work, keeps its tree, and
    /// the reason is said.
    #[test]
    fn closing_a_row_keeps_a_tree_holding_unlanded_or_uncommitted_work() {
        let env = util::isolated("co-closed-kept");
        let dir = lane(&env, "p", "p-001");
        let store = Store::open();
        let mut t = crate::model::Task::new("another", "p-002");
        t.project = Some("p".into());
        store.save_task(&t).unwrap();

        let ahead = checkout_dir(&dir, "p-001");
        ensure(&dir, &ahead, "p-001", "master").unwrap();
        std::fs::write(ahead.join("mine.txt"), "mine\n").unwrap();
        run(&ahead, &["add", "."]);
        run(&ahead, &["commit", "--quiet", "-m", "unlanded"]);
        let dirty = checkout_dir(&dir, "p-002");
        ensure(&dir, &dirty, "p-002", "master").unwrap();
        std::fs::write(dirty.join("loose.txt"), "loose\n").unwrap();

        let out = sweep_closed(&store, &["p-001".to_string(), "p-002".to_string()], false);
        assert!(out.removed.is_empty(), "removed {:?}", out.removed);
        let why = |id: &str| out.kept.iter().find(|(t, _)| t == id).map(|(_, w)| w.clone()).unwrap_or_default();
        assert!(why("p-001").contains("that master has not got"), "{:?}", out.kept);
        assert!(why("p-002").contains("uncommitted"), "{:?}", out.kept);
        assert!(ahead.join("mine.txt").exists() && dirty.join("loose.txt").exists());
        assert_eq!(closed_lines(&out).len(), 2);
    }

    /// A claim still held keeps the tree, with the verb that ends it — the
    /// same refusal the barrier's sweep makes.
    #[test]
    fn closing_a_row_keeps_a_tree_whose_claim_is_still_held() {
        let env = util::isolated("co-closed-claimed");
        let dir = lane(&env, "p", "p-001");
        ensure(&dir, &checkout_dir(&dir, "p-001"), "p-001", "master").unwrap();
        let store = Store::open();
        store.set_claim("p-001", json!({"workspace": "w-1"}));

        let out = sweep_closed(&store, &["p-001".to_string()], false);
        assert!(out.removed.is_empty());
        assert!(out.kept[0].1.contains("wsp despawn p-001"), "{:?}", out.kept);
    }

    /// `wsp-513`: a PR merged by squash leaves the tip off the trunk, and the
    /// landing line's note is what says it landed.
    #[test]
    fn a_squash_merged_rows_tree_is_collected_on_its_landing_note() {
        let env = util::isolated("co-squashed");
        let dir = lane(&env, "p", "p-001");
        let store = Store::open();
        let tree = checkout_dir(&dir, "p-001");
        ensure(&dir, &tree, "p-001", "master").unwrap();
        std::fs::write(tree.join("work.txt"), "work\n").unwrap();
        run(&tree, &["add", "."]);
        run(&tree, &["commit", "--quiet", "-m", "work"]);
        run(&dir, &["merge", "--quiet", "--squash", "p-001"]);
        run(&dir, &["commit", "--quiet", "-m", "squashed PR"]);
        assert!(git_ok(&dir, &["merge-base", "--is-ancestor", "p-001", "master"]).is_err());
        let tip = git(&dir, &["rev-parse", "p-001"]).unwrap().trim().to_string();
        let passed = |_: &str| true;

        assert!(stale(&dir, &|_| false, &passed).is_empty(), "no note: the branch still holds work");
        assert_eq!(foresee(&dir, &tree, "master").kept.as_deref(), Some("p-001"));
        let warned = || holding(&pick(vec![dir.clone()], "p-001").unwrap(), false, None);
        assert_eq!(warned(), ["1 commit not on master — `wsp land p-001`?"]);

        let mut t = store.find_task("p-001").unwrap();
        t.log(&format!("{} abc on master · since def {} {tip}", crate::log::LANDED, crate::lands::MERGED));
        store.save_task(&t).unwrap();

        assert!(warned().is_empty(), "a squash-merged tip was warned about: {:?}", warned());
        // A commit past the noted tip is work again.
        std::fs::write(tree.join("more.txt"), "more\n").unwrap();
        run(&tree, &["add", "."]);
        run(&tree, &["commit", "--quiet", "-m", "more"]);
        assert_eq!(warned(), ["2 commits not on master — `wsp land p-001`?"]);
        run(&tree, &["reset", "--quiet", "--hard", &tip]);

        let found = stale(&dir, &|_| false, &passed);
        assert_eq!(found.iter().map(|s| s.why).collect::<Vec<_>>(), [Why::Landed]);
        assert_eq!(foresee(&dir, &tree, "master").kept, None);
        let out = sweep(&dir, &|_| false, &passed, &all_ours, &|_| None, false);
        assert_eq!(out.removed, ["p-001"]);
        assert!(out.branches.is_empty(), "{:?}", out.branches);
        assert!(git(&dir, &["rev-parse", "--verify", "--quiet", "refs/heads/p-001"]).is_none(), "the branch stayed");

        // The same branch left without a tree is litter, not stranded work.
        run(&dir, &["branch", "p-001", &tip]);
        let out = sweep(&dir, &|_| false, &|_| false, &all_ours, &|_| None, false);
        assert_eq!(out.pruned, ["p-001"]);
        assert!(out.stranded.is_empty());
    }

    /// `wsp-508`: a piece's tree and branch are named by its id (`p-001-2`) and are
    /// its row's — finished when the row is, known to the store, and a branch left
    /// without a tree is a stray of that row rather than a name nobody owns.
    #[test]
    fn a_pieces_tree_and_branch_are_its_rows_never_an_orphan() {
        let env = util::isolated("co-piece");
        let dir = lane(&env, "p", "p-001");
        let store = Store::open();
        let tree = checkout_dir(&dir, "p-001-2");
        ensure(&dir, &tree, "p-001-2", "master").unwrap();
        std::fs::write(tree.join("board.txt"), "board\n").unwrap();
        run(&tree, &["add", "."]);
        run(&tree, &["commit", "--quiet", "-m", "the board"]);

        assert!(!finished(&store)("p-001-2"), "the row is open");
        assert_eq!(naming(&store)("p-001-2"), Whose::Task, "the row's, not a stranger's");
        assert_eq!(naming(&store)("q-009-2"), Whose::Stranger, "a row nothing knows is still nobody's");
        assert!(
            stale(&dir, &finished(&store), &|_| false).iter().all(|s| s.task != "p-001-2"),
            "a piece tree holding work its row's trunk has not got is not stale"
        );

        // The tree goes, the branch stays with its commits: a stray of the row.
        remove(&dir, &tree);
        let strays = strays(&dir, &naming(&store));
        let s = strays.iter().find(|s| s.branch == "p-001-2").expect("the branch is reported");
        assert_eq!((s.whose.clone(), s.commits), (Whose::Task, 1));
        assert!(stranded_line(s).contains("a piece of p-001"), "{}", stranded_line(s));

        // And it is finished with the row.
        let mut t = store.find_task("p-001").unwrap();
        t.set_status(crate::model::Status::Done);
        store.save_task(&t).unwrap();
        assert!(finished(&store)("p-001-2"));
    }
}
