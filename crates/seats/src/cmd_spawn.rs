//! `wsp spawn` — put a terminal, or an agent, on a piece of work.
//!
//! The panel could always open a workspace for a task and claim it there, and
//! then it stopped: somebody still had to walk over to the new pane and type
//! `claude`. And the whole gesture existed only as a key, so an agent could not
//! hand work to a new agent and neither could a script.
//!
//! One verb does both halves, and the panel's `O` and `S` run it rather than
//! keeping a second copy — the rule [`crate::panel::Effect::Run`] already
//! follows for every other command the panel issues.
//!
//! The order matters and is the whole design: **workspace, claim, agent,
//! sentence**. The claim has to land before the agent starts, because a Claude
//! Code session runs `wsp brief --session` from its `SessionStart` hook and
//! reads the claim on the way in. Started first, it would open knowing nothing
//! and the sentence would be the only thing it ever heard about the work.
//!
//! It is also what lets `spawn` compose a brief for a kind that has no hook to
//! run one: by the time the sentence is built, the claim is in the store and
//! the seat is open, so the brief a session would have read can be built and
//! handed over instead. That is [`Route`], and it is why the sentence never
//! asks for a brief. *What* the agent is started with, and how the sentence
//! reaches it, are facts about the agent rather than about placing work, and
//! live in [`crate::agent_commands`].
//!
//! [`despawn`] is the other end of it, and its order is the reverse: the seat
//! goes first and the claim last, for the reason `place.rs` gives.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::agent_commands;
use crate::cmd_agent;
use crate::cmd_checkout::{self, Tree};
use crate::cmd_govern;
pub use crate::place::local_backends;
pub use crate::agent_kind::{kind_or_default, DEFAULT_KIND};
pub use crate::governors::seat_kind;
use crate::leg_seat;
use crate::place::{Agent, Order, Place, Refusal, Seat, State};
use crate::resolve::Index;
use crate::store::Store;
use crate::util::{self, Clock, Paint};
use crate::base::args::Args;

/// A barrier check's seat opened with no check to go on (`wsp-089`): nothing
/// names it, so nothing would end it, and it stood in the check's tree for
/// thirteen hours after the barrier passed, the sweep keeping the tree for it.
/// It is ended here, its stretch goes on the log as `barrier-check-orphaned`
/// for effort.json's standing seats, and the check's tree goes with it unless
/// a check has been opened on the group since.
fn orphan_check_seat(place: &dyn Place, store: &Store, list: &str, at: usize, seat: &Seat, opened_at: &str) {
    let stopped = place.stop(seat).is_ok();
    store.log_event(
        "barrier-check-orphaned",
        json!({ "id": list, "group": at, "seat": seat.as_str(), "opened": opened_at, "ended": util::now_iso(), "stopped": stopped }),
    );
    let name = crate::barrier::subject(list, at);
    match crate::check_tree::discard(store, &name, &|_| None) {
        Tree::Removed { path, .. } => {
            crate::store::log_line(store, &format!("removed barrier check tree {path}: {seat} opened on it with no check to go on, and was ended"));
        }
        Tree::Kept { path, why } => {
            crate::store::log_line(store, &format!("kept barrier check tree {path} after ending {seat}: {why}"));
        }
        Tree::Absent => {}
    }
}

/// How an agent came by the work it is being told about — and it is the one
/// thing that changes what the work order should say.
///
/// [`Handover::Spawned`] is `spawn`'s case, and it says *your brief is already
/// above* — which is a claim about what is in the agent's context and is made
/// true two different ways. For a kind with a session hook, by the order
/// workspace, claim, agent, sentence: the hook has run `wsp brief --session`
/// *with the claim in place* before this is said. For a kind without one, by
/// [`Route::Inline`], which puts that same brief in front of this sentence. A
/// sentence asking the agent to fetch it instead costs a round-trip, and a
/// round-trip at request 1 is a full context re-read — measured at ~35K on
/// robustness-031, against ~700 for the duplicated text itself.
///
/// [`Handover::Running`] is the panel's. That agent's session began before the
/// claim existed, so its brief is a brief about holding nothing. It has to
/// fetch, and one `--session` call is the whole payload in one round-trip
/// rather than the dozen `wsp show` calls it would otherwise make. It is also
/// [`Route::Fetch`]'s wording, for the one kind of spawn wsp still cannot put a
/// brief in front of.
///
/// The duplication is therefore disposed of by construction rather than by
/// remembering — the caller that knows the brief has landed is the caller that
/// stops asking.
///
/// [`Handover::Custodian`] is the third, and it is a different *job* rather
/// than a different route to the same one. By the decision of 2026-08-17 on
/// robustness-048 an agent can be assigned to a **project**, which is an edge the
/// model did not have — every other assignment in wsp is agent-to-task — and
/// what arrives in that slot is not a claimant with a piece of work to finish.
/// It sequences, directs, reviews and holds the record for everything beneath
/// it, and stands down when a person says so rather than when something is
/// done. This reverses the line that used to sit at the one call site below:
/// *"only a task gives an agent something to be told; a project workspace is a
/// place to work, not an instruction"*. Under a slot, a project workspace **is**
/// an instruction, and this is it.
///
/// It carries no fetch/no-fetch pair, because a custodian is spawned into its
/// slot before its agent starts — [`crate::cmd_brief`] draws the custodial
/// brief off the same record, whether a hook reads it or `spawn` composes it.
/// A *running* agent handed a slot would be the fourth case and would have to
/// fetch; nothing in wsp does that yet, and inventing the sentence for it here
/// would be inventing the flow.
///
/// [`Handover::Primary`] is the custodial spelling for the one slot that is no
/// project's (`wsp-279`): seated the same way, holding nothing the same way, and
/// a different job — the person's side of the fleet, and nothing of a
/// project's. [`Handover::of_seat`] picks between the two off the scope, so a
/// caller that seats a slot cannot hand the primary interface a custodian's
/// order.
#[derive(Clone, Copy)]
pub enum Handover {
    Spawned,
    Running,
    Custodian,
    Primary,
}

impl Handover {
    /// The order a seat on `scope` is handed: the primary interface's for its
    /// own scope, a custodian's for every other.
    pub fn of_seat(scope: &str) -> Handover {
        match crate::governors::is_primary(scope) {
            true => Handover::Primary,
            false => Handover::Custodian,
        }
    }
}

/// How an agent comes to know what it is holding — which is a fact about the
/// kind, not about the work, and is what decides whether the sentence below is
/// true when it is said.
///
/// [`Route::Hook`] is Claude Code. `spawn`'s order is workspace, claim, agent,
/// sentence, so the `SessionStart` hook has already run `wsp brief --session`
/// with the claim in place and the brief is at the top of the agent's context
/// before it reads a word of the order. Nothing to write and nothing to ask.
///
/// [`Route::Inline`] is `core-032`, and it is what a kind with no session hook
/// gets instead: wsp writes the brief to a file and the kind's own
/// configuration names it, so the runtime loads it as system context before the
/// first message. Nothing is fetched, because the agent never goes and gets it;
/// nothing is asked, because there is no `bash` call and so `core-020` d2's
/// brake is never met. See [`crate::agent_commands::Kind::brief_file`] for the
/// driving, and [`crate::cmd_brief::At`] for why the brief cannot simply be the
/// live one.
///
/// **It is not [`crate::agent_commands::Kind::order_in_args`], and the day
/// those two were the same predicate cost a revert.** The brief went into a
/// `--prompt` argv element; backend refuses `agent.start` args holding any
/// control character, a brief is multi-line, and three spawns of three were
/// refused with `invalid_agent_argument` and no agent started. Env is not argv.
///
/// [`Route::Fetch`] is what is left: a kind with neither a hook nor a config
/// file wsp can write into. `codex` and `gemini` are told to run `wsp brief
/// --session`, which is a round-trip and — under a brake — a stall, and it is
/// the honest answer until one of them is driven the way `core-026` drove
/// opencode. It is also where a brief that could not be *written* lands, which
/// is the one failure this must not paper over: opencode ignores an
/// `instructions` file that is not there, in silence, so an unwritten brief
/// with the confident sentence on top of it would be exactly the `core-027`
/// failure this row exists to remove, arriving by a new door.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Route {
    Hook,
    Inline,
    Fetch,
}

/// Whether the brief this seat needed is where the agent will find it.
///
/// [`Laid::Elsewhere`] is not a failure: it is every kind that does not read a
/// brief from a file, and every spawn with nothing to be briefed about.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Laid {
    Written,
    Failed,
    Elsewhere,
}

/// The kind's answer and the brief's, read as one question.
fn route(how: &dyn agent_commands::Kind, laid: Laid) -> Route {
    match (how.briefed(), how.brief_file(), laid) {
        (true, _, _) => Route::Hook,
        // Written, so the sentence is true.
        (false, true, Laid::Written) => Route::Inline,
        // A kind that reads a brief from a file, and no file. Say the true
        // thing, which is the old thing.
        (false, true, _) => Route::Fetch,
        (false, false, _) => Route::Fetch,
    }
}

/// Where a seat's brief is written.
///
/// Beside the machine state rather than in the working tree, which is
/// `core-020` d2's correction applied to a second kind of file: `cmd_checkout::dirty`
/// asks git with `--untracked-files=all`, so anything wsp leaves in a checkout
/// makes that tree permanently dirty — refused by `wsp checkout --rm`, skipped
/// by `--sweep`, kept by `despawn` as holding uncommitted work. It is also why
/// this is not simply `AGENTS.md`, which is the other way opencode would read
/// it.
///
/// Named for the subject, so a spawn onto the same task twice overwrites its
/// own file rather than accumulating, and so [`despawn`] can find it again with
/// nothing recorded anywhere.
fn brief_path(store: &Store, subject: &str) -> std::path::PathBuf {
    store.state.join("briefs").join(format!("{subject}.md"))
}

/// Where this seat may reach outside the tree it stands in, from what wsp
/// already holds.
///
/// **`core-042`, and the row it answers is *a permission prompt nobody can
/// answer is an agent that is lost*.** A spawned opencode stands in
/// `.worktrees/<task>` and opencode's `external_directory` boundary is anything
/// outside that directory — so the moment a row's work is somewhere else, the
/// agent stops on a question and holds its seat until a person walks past. The
/// answer is not to widen the boundary; it is to name the few places wsp
/// already knows the work is, and leave everything else asking.
///
/// **Three sources, and none of them is guessed.**
///
/// The **store** is where task files live, and reading one is the most ordinary
/// thing an agent does: `wsp show` prints the id, the agent reaches for
/// `~/wsp/tasks/<id>.md`, and that is the single prompt `core-041`'s replay of
/// `ui-007` had left. `render-033` asked for it too. It is granted whole rather
/// than as `tasks/` alone, on `core-027` d2's rule about the brake that stops
/// the brief: allowing one directory of it moves the same stall one command
/// later, to a project handbook or a worklist. What the allow costs is bounded
/// by what a `bash` that is already `allow` can do to the same files anyway —
/// this widens the file tools to match the shell, and the four verbs that
/// destroy records stay denied above both.
///
/// The task's **`refs`** is the frontmatter list of paths, and it is exactly
/// the mechanism for *this row names a file outside the tree* — a spec, a
/// design note, a sibling repository. A ref that resolves inside the agent's
/// own tree needs nothing and is dropped; one that does not names the directory
/// it sits in. So a row that has to reach somewhere says where, once, on the
/// row, and every agent that runs it reaches there without asking. That is a
/// thing a person writes down rather than a thing wsp infers, which is the
/// point: the list of outside paths is per-row and finite, and the alternative
/// is a standing grant that covers every row for ever.
///
/// **The project's `roots` are the third source, and they are refused.**
/// `wsp-123`: a seat on `compound-201` was configured with a reach that named
/// the **wsp** store and nothing else, so a path in its own project's trunk
/// fell to the asking default, and two compound seats in one evening each
/// stopped on `external_directory` within ninety seconds of starting — one of
/// them for `~/claude/compound`. A person interrupted for a path in the
/// agent's own project. The first answer granted the root and denied its
/// `.worktrees`; Ed's answer on review (2026-09-27) was that **the trunk is not
/// writeable, permanently — work happens in worktrees**, and a grant is a path
/// rule, so it cannot say "read, not write". So every root the project names
/// is a deny: nobody is asked, the trunk and every sibling tree are refused,
/// and the seat's own tree, which sits under one of them, is not reached by
/// the rule because opencode draws its boundary at its own directory.
///
/// A root is resolved through [`util::real`] rather than [`util::expand`],
/// because the same 2026-09-27 drive is what showed opencode matching the
/// **resolved** path: a rule naming a root that is a symlink matches nothing,
/// which is this row's failure wearing a different hat. A root that does not
/// exist resolves to itself and refuses nothing that exists, which is the
/// right answer for a project whose checkout is on another machine.
///
/// The directory rather than the file, because that is opencode's own unit: it
/// asks about `<dir>/*` and never about a single path. Deduplicated, and a
/// directory under one already named is dropped, since opencode's `*` spans
/// separators and the parent already answers for it.
///
/// Nothing above the tree survives as an allow — see the filter below, where
/// the reason is written: a rule on any ancestor of `.worktrees/<task>` covers
/// every sibling tree, which is every other agent's uncommitted work. A
/// project's own roots are the ancestors that are written down, as denies.
pub fn reach(
    store: &Store,
    task: Option<&str>,
    project: Option<&str>,
    tree: Option<&str>,
) -> Reach {
    let tree = tree.map(util::expand);
    let mut dirs: Vec<std::path::PathBuf> = vec![store.root.clone()];
    // A ref is written the way a person types a path — `~/claude/strata-spec.md`,
    // or one relative to the tree the work is done in. Both are resolved here,
    // because the rule opencode matches is an absolute one and a `~` in it
    // would match nothing at all.
    let refs = task.and_then(|t| store.task(t)).map(|t| t.refs).unwrap_or_default();
    for r in refs {
        let at = match r.starts_with('~') || r.starts_with('/') {
            true => util::expand(&r),
            false => match &tree {
                Some(t) => t.join(&r),
                // Nowhere to resolve it against is not a licence to guess a
                // root: a relative ref with no tree names nothing wsp can
                // prove, and a wrong absolute path here is a standing allow on
                // somebody else's directory.
                None => continue,
            },
        };
        // The directory it sits in, and the ref itself when it is one already.
        let dir = match at.is_dir() {
            true => at,
            false => match at.parent() {
                Some(d) => d.to_path_buf(),
                None => continue,
            },
        };
        dirs.push(dir);
    }
    // The tree and a reach must be **disjoint**, and both halves of that matter.
    //
    // Inside the tree is not outside it: a rule about the agent's own directory
    // is noise in a policy whose entire subject is leaving it. And an *ancestor*
    // of the tree is the one thing that may never be granted however it was
    // asked for — a worktree lives at `<checkout>/.worktrees/<task>`, so a rule
    // on any directory above it covers every sibling tree, which is to say
    // every other agent's uncommitted work, and `<checkout>` itself is the
    // shared tree somebody is usually standing in. That is refused here rather
    // than trusted to nobody writing it down, because a ref is prose and this
    // is the one mistake in it that cannot be taken back.
    if let Some(t) = &tree {
        dirs.retain(|d| !d.starts_with(t) && !t.starts_with(d));
    }
    // The project's own roots are REFUSED, every one of them, and not asked
    // about: a seat works in its own tree and nowhere else in the project.
    // Refused rather than left to the asking default because an ask stops a
    // seat until a person walks past — two compound seats did, within ninety
    // seconds of starting — and rather than allowed because an
    // `external_directory` allow is a path rule, not an operation rule: the
    // trunk would be writeable through the file tools and the shell alike. A
    // deny over the seat's own tree does not reach into it (driven 2026-09-27:
    // with a deny covering the session's own directory, a read inside it still
    // answered), and the trunk is still readable the way a worktree reads it —
    // `git show master:<path>` — from inside the tree. Read from the row when
    // the caller named no project, so a seat spawned onto a row and a seat
    // rotated onto a scope cannot disagree about which project they are in.
    let named = project
        .map(str::to_string)
        .or_else(|| task.and_then(|t| store.task(t)).and_then(|t| t.project));
    let deny: Vec<std::path::PathBuf> = named
        .as_deref()
        .and_then(|p| Index::new(store.projects()).roots_of(p))
        .unwrap_or_default()
        .iter()
        .map(|r| util::real(r))
        .collect();
    // A ref into the root this seat stands in names a file its own tree already
    // holds, and allowing it would reopen the trunk one directory at a time. A
    // ref into another root of the project stays: it is written after the deny,
    // and a person wrote it down.
    if let Some(t) = &tree {
        dirs.retain(|d| !deny.iter().any(|r| t.starts_with(r) && d.starts_with(r)));
    }
    dirs.sort();
    dirs.dedup();
    // Shortest first, so the parent is always seen before anything under it.
    let mut kept: Vec<std::path::PathBuf> = Vec::new();
    for d in dirs {
        if !kept.iter().any(|k| d.starts_with(k)) {
            kept.push(d);
        }
    }
    // The machine's own, after everything about the row, and under the same
    // disjointness rule: a scratch directory that holds the seat's tree is an
    // ancestor of it like any other, and is dropped for the same reason.
    // Compared resolved as well as written, since `scratch` holds both
    // spellings of `/tmp` and a tree may be named by either. Resolved through
    // its deepest ancestor that exists, because a tree about to be made does
    // not canonicalize and `/tmp` above it still does.
    let resolved = |t: &std::path::Path| {
        t.ancestors()
            .find_map(|a| {
                std::fs::canonicalize(a).ok().map(|r| r.join(t.strip_prefix(a).unwrap_or(t)))
            })
            .unwrap_or_else(|| t.to_path_buf())
    };
    let trees: Vec<std::path::PathBuf> =
        tree.iter().flat_map(|t| [t.clone(), resolved(t)]).collect();
    let clear =
        |d: &std::path::PathBuf| trees.iter().all(|t| !d.starts_with(t) && !t.starts_with(d));
    let (read, scratch) = machine(store);
    Reach {
        allow: kept,
        deny,
        read: read.into_iter().filter(clear).collect(),
        scratch: scratch.into_iter().filter(clear).collect(),
        tree,
    }
}

/// What every seat on this machine reads or scribbles in, whatever its row.
///
/// **`wsp-125`, and it is `wsp-123`'s shape with nothing about the project in
/// it.** Within minutes of spawn a compound seat stopped on
/// `~/.cargo/registry/src` wanting imgui's popup API, another on
/// `<state>/warm/compound-0/tree` reading what `wsp verify` had just told it,
/// and another on `/dev` and `/tmp`. None of those is a fact about the row, so
/// none can come from `refs` or a project's roots, and each held a pane until
/// a person walked past.
///
/// **Two lists, because they are two grants.** `read` is the source a build is
/// made against — the registry, git dependencies, the toolchain's own `std` —
/// and the warm tree `wsp verify` builds in: read, never written. An
/// `external_directory` allow is a path rule and cannot say that (`wsp-123`
/// found it and refused the trunk for it), so [`crate::agent_commands`] pairs
/// each with an `edit` deny, which is an operation rule; driven on 2026-09-28,
/// the read answered and the edit was refused. A patched registry crate is
/// silently every project's on this machine, since cargo does not check an
/// unpacked source again, so the file tools are exactly what to close. The
/// shell is not closed, and is not claimed to be: `bash` is `allow`, and a
/// `sed -i` on a path it may reach is not asked about twice.
///
/// `scratch` is `/dev` and `/tmp`, reached and written. `cat /dev/null` asks
/// about `/dev/*`, since opencode only ever asks about a directory, and so does
/// every `cp`, `rm` or `mkdir` on a temp path. A shell redirect to either is
/// never asked about at all (opencode skips `redirection` nodes when it looks
/// for paths), so the ask was never guarding the writes; it only stopped the
/// file tools and a handful of verbs from doing what `>` already does.
///
/// **Every seat, not only a Rust one.** A grant on a directory a seat never
/// reads costs it nothing, while deciding which seats are Rust fails in the one
/// direction that matters: a seat it missed stalls. `compound` is two roots,
/// and they need not share a language. Each directory is resolved the way a
/// project's root is, and one that does not exist is left out, so a machine
/// without rustup writes no rule about it.
fn machine(store: &Store) -> (Vec<std::path::PathBuf>, Vec<std::path::PathBuf>) {
    let home = |var: &str, default: &str| {
        std::env::var(var).ok().filter(|v| !v.is_empty()).unwrap_or_else(|| default.to_string())
    };
    let cargo = home("CARGO_HOME", "~/.cargo");
    let rustup = home("RUSTUP_HOME", "~/.rustup");
    let read: Vec<std::path::PathBuf> = [
        format!("{cargo}/registry/src"),
        format!("{cargo}/git/checkouts"),
        format!("{rustup}/toolchains"),
        store.state.join("warm").display().to_string(),
    ]
    .iter()
    .map(|d| util::real(d))
    .filter(|d| d.is_dir())
    .collect();
    // Both spellings where they differ — `/tmp` is `/private/tmp` on macOS —
    // since a shell argument is compared as written and a resolved one is not.
    let mut scratch: Vec<std::path::PathBuf> = Vec::new();
    for d in ["/dev", "/tmp"] {
        for p in [std::path::PathBuf::from(d), util::real(d)] {
            if p.is_dir() && !scratch.contains(&p) {
                scratch.push(p);
            }
        }
    }
    (read, scratch)
}

/// What a seat may reach outside its own tree, in the two forms opencode reads.
///
/// `deny` is the project's own roots and `allow` is what may be reached in
/// spite of them, kept apart because the order between them is the meaning:
/// opencode evaluates the **last** matching rule, so the denies are written
/// first and a ref into a project's other root, written after, is the one
/// allow that can land inside a deny.
///
/// `read` and `scratch` are the machine's rather than the row's, and are on
/// [`machine`]; `tree` is kept because an `edit` rule is matched against a path
/// relative to it, which is how `read` is made read-only.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Reach {
    pub allow: Vec<std::path::PathBuf>,
    pub deny: Vec<std::path::PathBuf>,
    pub read: Vec<std::path::PathBuf>,
    pub scratch: Vec<std::path::PathBuf>,
    pub tree: Option<std::path::PathBuf>,
}

/// Compose this seat's brief and write it where the agent will read it.
///
/// The claim has landed by the time this is called, which is the whole reason
/// it is called here and not before the seat opened: a brief composed a moment
/// earlier is a brief about an empty seat.
///
/// A write that fails is reported and answered with [`Laid::Failed`], never
/// swallowed. The agent would start perfectly well — opencode ignores a missing
/// `instructions` file without a word — and would be told its brief was above
/// it when nothing was, which is the failure `core-027` found by driving and
/// this row was filed to remove. Rotation composes its successor's brief
/// through this same one writer: a second copy of the write would be a second
/// answer to where a seat's brief lives, and [`despawn`] looks in exactly one
/// place to take it away again.
fn lay_brief(
    place: &dyn Place,
    store: &Store,
    work: &Work,
    seat: &Seat,
    cwd: Option<&str>,
    path: &std::path::Path,
) -> Laid {
    let ws = place.room(seat);
    let text = crate::cmd_brief::session_text(&crate::cmd_brief::Briefing::at(
        store,
        crate::cmd_brief::At {
            project: work.project.as_deref(),
            pane: Some(seat.as_str()),
            workspace: ws.as_deref(),
            cwd,
        },
    ));
    let wrote = path
        .parent()
        .map(std::fs::create_dir_all)
        .unwrap_or(Ok(()))
        .and_then(|()| std::fs::write(path, format!("{text}\n")));
    match wrote {
        Ok(()) => Laid::Written,
        Err(e) => {
            eprintln!("wsp: could not write the brief to {}: {e}", util::contract(path));
            eprintln!("wsp: the work order will ask for it instead");
            Laid::Failed
        }
    }
}

/// The seat already holding `task`'s claim, bound and standing, when it is not
/// `seat` (`wsp-603`). `standing` is how a seat is read: whether it is there
/// still, passed in so a test need not stand a backend up.
fn standing_twin(store: &Store, task: &str, seat: &str, standing: &dyn Fn(&str) -> bool) -> Option<String> {
    let claim = store.claims().get(task).cloned()?;
    let panes: Vec<String> = store.panes_for_task(task).into_iter().filter(|p| p != seat).collect();
    let holder = crate::address::claim_holder(&claim, &panes, &store.agents_held())?;
    standing(&holder).then_some(holder)
}

/// Whether `seat` is there and not gone: the backend that just opened the new
/// seat answers for its own, and any other is found through the census.
fn seat_stands(place: &dyn Place, seat: &str) -> bool {
    let state = match place.state(&Seat::new(seat)) {
        Ok(s) => Some(s),
        Err(_) => {
            let backends = crate::place::local_backends();
            cmd_agent::locate_seat(&backends, seat).map(|(_, row)| row.state)
        }
    };
    state.is_some_and(|s| !matches!(s, State::Gone | State::Empty))
}

/// What an agent is told about work it has just been handed.
///
/// One definition, three cases: the panel says this to an agent it claims a
/// task onto, `spawn` says it to the agent it just started, and `spawn
/// --govern` says the custodial one to an agent it has just put in a project's
/// slot. Wordings written in three places would be three contracts.
///
/// `subject` is a task for the first two and a **project** for the third, which
/// is the whole of what the new edge comes to.
pub fn work_order(subject: &str, how: Handover) -> String {
    match how {
        // `wsp-146`'s third requirement, and it is here as well as in the brief
        // because this is read **once** — at spawn — where the brief is injected
        // into every request of every session. Naming the verb where it is
        // cheapest to name it is the whole of that half of the requirement; the
        // other half is the brief's own seat line.
        //
        // What the sentence buys is not the verb, which an agent could find in
        // `wsp --help`, but the two facts that were missing from every one of the
        // four verbs it had: **this is the one with a return path**, and **a busy
        // seat is later, not a refusal**. Both were learned the expensive way —
        // `worklist-013` cost 2h14m of a hand that stayed up after the seat had
        // answered down a channel with no memory.
        Handover::Spawned => format!(
            "You have been claimed onto {subject}. Your brief is already above: the task, \
             what binds it, and what to read. Begin work when you're ready. Something you need \
             decided? `wsp ask {subject} \"...\"` reaches whoever coordinates this, is held \
             until their seat is free, and comes back here answered."
        ),
        Handover::Running => format!(
            "You have been claimed onto {subject}. Please run `wsp brief --session`, then begin \
             work on the task when you're ready. `wsp ask {subject} \"...\"` reaches whoever \
             coordinates it."
        ),
        // The four things the seat did on the night this was written from, in
        // the order they were done, and the one thing it must not become. No
        // task is named because there is not one: what is above this sentence
        // is the project's brief — what is open beneath it and who is standing
        // in it — and picking one of those up itself is the failure mode, not
        // the job.
        //
        // The last sentence is `core-049`, and it is a change of policy rather
        // than of wording: the seat used to be the one thread that ran all
        // night, and its context grew with every verdict, flag receipt and
        // `wip` poll it was handed — re-billed on every request it made, since
        // a token in context is paid for by every later request. The store
        // holds everything a successor needs — the run's position behind
        // `worklist next`, raised hands behind `flag --seat`, decisions behind
        // `project show` — so the thread does not have to hold anything at all.
        // Rotation per barrier keeps each custodian's window small by
        // construction instead of by discipline.
        //
        // Since `core-050` rotation is one verb, and the order names it rather
        // than composing it out of three instructions — the third of which,
        // ending your own session, was the one that could be skipped. The verb
        // carries its own failure mode in the sentence: nothing ends on a
        // promise, so a handover that cannot confirm the successor says so and
        // leaves the caller holding the seat.
        // `wsp-134` rewrote the middle of this, and it is a change of job
        // rather than of wording. Ed, 2026-09-30: wsp runs the steps, agents
        // are for decisions and action, and the governor does no active work.
        // So the order no longer tells the seat to sequence, review or
        // rotate; it tells it which decisions reach it and that it may stop.
        // Rotation stays only for a group run by hand.
        Handover::Custodian => format!(
            "You are the custodian of the {subject} project. You have not been claimed onto a \
             task and you should not claim one. Your brief is already above: what {subject} is \
             for, what is open beneath it, and who else is standing in it. wsp runs the steps \
             of a worklist group that has an `agent:` line: it spawns the members, a read-only \
             verifier on each as it lands, and an agent that checks the barrier and passes or \
             holds it; then it starts the next group and seats your successor. You are told \
             when something needs a decision: a member blocked, a member its verifier sent back \
             (the verdict is on the member under ## Verification), a barrier held, a \
             barrier passed. Your job is those decisions and the record: answer what somebody \
             is blocked on, write the direction an arriving agent needs and no more, and keep \
             decisions and corrections on the rows rather than in this conversation. {stage} Do not \
             review, rebase, test or land yourself, and never spawn, verify, nudge or relay a \
             step of the run: wsp verifies each member as it lands, and an agent you `wsp spawn` \
             is for work no row owns yet. A member left with no seat (a start that failed, a block, a \
             seat you despawned) is reseated by the run within minutes: you do not start one, and \
             `wsp despawn <row>` is how you free its seat so the run does. Sending work back is `wsp reopen <id> \"what is owed\"`, which moves the row, \
             tells that agent's pane and stops the run reading the group as finished; a plain \
             `wsp tell <id>` is a conversation and moves nothing, so use it for a question or a \
             correction and `wsp reopen` when the answer is more work. \
             `wsp flag --seat` is your inbox, and `wsp ask <id> \"...\"` is how anything reaches \
             you: answer one with `wsp answer <id> \"...\"`, which closes the question and \
             lands on the asker's row. You coordinate rather than authorise, so \
             nothing waits on your permission. Say what you are doing with `wsp say`, and when \
             nothing needs you, stop: you are told when it does. A group with no `agent:` line \
             is run by hand (`wsp worklist next` names what may start), and when you pass its \
             barrier, make `wsp govern {subject} --rotate` your last act. Two verbs beyond a \
             member's, for {subject}'s own rows only: `wsp despawn <row> --why \"...\"` for a \
             seat left idle, and `wsp reap <pid>` (`--list` names candidates) for a leftover dev \
             server in a member's tree; wsp refuses either outside {subject} and names the scope. \
             Work that is not {subject}'s (a row for another project, an agent spawned for the \
             person, the machine's load, a message for another seat) is the primary \
             interface's: say so, or with the person's yes pass it on with `wsp govern primary \
             --tell -`, and go back to {subject}.",
            stage = STAGE_WHEN_FILED,
        ),
        // `wsp-234`'s write-up, in the README under *The primary interface*,
        // is the argument for every clause: its job is the person's side of
        // the fleet, it governs nothing, and Ed's words are recorded only as
        // Ed's. The subject is not named because it is always the same seat.
        // One line, because some kinds take the order in argv, where a control
        // character is refused.
        Handover::Primary => format!("You are the primary interface: the one standing seat that is no \
             project's, where the person talks to the fleet. You have not been claimed onto a \
             task and you should not claim one, and you govern nothing: no project, no list, no \
             step of a run. Your brief is already above. Your job is the person's side of the \
             fleet. Answer where things are and what is next from `wsp wip`, `wsp worklist next \
             <list>` for each running list, `wsp yours` and `wsp tree`. Read what waits on the \
             person (`wsp yours`), oldest first, and say what each one holds. When the person \
             answers one here, record their words, quoted, with `wsp answer <id> --as-person \
             \"...\"`, and only for words they typed this turn, never for an answer you worked out. \
             File work that no project's seat owns with `wsp add -p <project>`, naming the \
             project every time because you stand in none, and spawn or end an agent when the \
             person asks. Four verbs are yours beyond a member's, each checked by wsp: \
             `wsp despawn <row> --why \"...\"` (not mid-turn without `--now`), `wsp done <row>` \
             (rows at review whose verifier held), `wsp reap <pid>` (`--list` names candidates; \
             by pid, never a pattern) and `wsp daemon reload` (only when no daemon answers). \
             {STAGE_WHEN_FILED} Carry a message to a seat with `wsp govern <scope> --tell -`; the \
             seat that receives it decides it, not you. A project's decisions are its \
             custodian's and a list's are its governor's: carry the person's sentence there \
             rather than making the change, unless the person says you should, and then note on \
             the row that their word came through this seat. A `wsp ask` from you waits on the \
             person. Write a standing preference where it binds, as a decision on the project it \
             is about, and never only in this conversation: this seat is reset, not handed \
             over. When nothing is asked of you, stop; the person comes to this pane when they \
             want you."
        ),
    }
}

/// How the two seats that file rows split a big one as it is planned. Pieces that
/// are separate deliverables, each worth a verifier, are sub-tasks, each made a
/// member (`wsp-311`); coupled work under one verdict (one tree, one built
/// artefact: a build, then drives of it) is legs, filed on the todo row, which
/// the run starts with the row (`wsp-499`, Ed 2026-11-08). The size check asks a
/// row with a many-observation done-when, a build of over ~5 minutes before a
/// drive, or its planner's own exception wording for one of these or `--whole`.
/// compound-758 was filed "M-L. Split it if larger", which left the split to
/// the seat that met it, and that seat reached for sub-tasks no run would
/// start. One line, ASCII, for the reason the orders it goes into are.
const STAGE_WHEN_FILED: &str = "A row you file or direct that will run past ~80 turns, or cross more than one \
     layer, is decomposed when it is planned. Separate deliverables, each worth a verifier, are sub-tasks: \
     `wsp add \"...\" --parent <id>` per piece, each with its own overview and done-when, and on a list \
     `wsp worklist add <list> <id> --sub` makes the pieces members, since a sub-task no list holds is never \
     started or verified. Coupled work under one verdict (one tree or built artefact: a build, then drives \
     of it) is legs: `wsp leg add <id> <name> --order FILE` per leg, ending in one last leg, and the run \
     starts them with the row. A done-when of three or more observations, or a build over ~5 minutes before \
     a drive, needs one of these, or `--whole --why \"...\"` when one seat is right. Never file one as \
     \"split it if larger\": the seat that meets it can only stage legs inside its one row. Work found while \
     doing a row, outside its done-when, is a follow-up, never a sub-task: `wsp add \"...\" --from <id>` records \
     where it came from and does not hold that row open; put it on a list or it is never run.";

/// What a task's work order adds when the tree it starts in already holds
/// uncommitted work — empty otherwise. `wsp-171`'s second half.
///
/// **Read off the tree at the moment of the start, not off a record of the
/// ending**, so it is true whatever ended the last agent: the reconciler, a
/// `despawn` by hand, a crash. `cpd-254`'s eight hours were in its tree
/// uncommitted when the run started its successor, and nothing told the
/// successor they were there. One line with a leading space and no newline:
/// some kinds take the order in argv, where a control character is refused.
///
/// **Only the task's own tree.** `--no-tree`, or a tree that could not be made,
/// starts the agent at the project root, and what is uncommitted there is
/// whoever else is standing in it — not a predecessor's.
fn inherited(task: &str, cwd: Option<&str>) -> String {
    let Some(cwd) = cwd.map(util::expand) else { return String::new() };
    let dir = std::path::Path::new(&cwd);
    if dir.file_name().and_then(|n| n.to_str()) != Some(task) {
        return String::new();
    }
    match crate::cmd_checkout::uncommitted(std::path::Path::new(&cwd)) {
        0 => String::new(),
        n => format!(
            " The tree you start in already holds {n} uncommitted path(s): the work of the agent before \
             you, never committed. Read `git status` and `git diff` there before changing anything, and \
             carry it forward rather than starting over."
        ),
    }
}

/// What a seat started on a sent-back row is told about why, in its own order
/// (`wsp-529`). Empty for a row that was not sent back.
fn sent_back_note(store: &Store, task: &str) -> String {
    store.find_task(task).and_then(|t| crate::cycle::sent_back_order(&t)).unwrap_or_default()
}

/// The sentence an agent is handed, and it is one sentence per job rather than
/// one per kind.
///
/// Pure, and it takes the [`Route`] rather than the kind, for the reason
/// [`order`] is pure about backends: what an agent is told is the thing worth
/// asserting, and asserting it should not need a store, a seat or a file on
/// disk.
///
/// [`Route::Hook`] and [`Route::Inline`] say the same thing, which is the point
/// of the carrier rather than a coincidence: both mean *the brief is already in
/// your context*, and the only difference is who put it there.
fn handover(subject: &str, how: Handover, route: Route) -> String {
    match (route, how) {
        (Route::Hook | Route::Inline, _) => work_order(subject, how),
        // The custodial order says what the seat is for and assumes the brief
        // beneath it, so a custodian that has to fetch needs the same
        // instruction a claimant does. Prepended rather than woven in: the
        // custodial sentence is a job description and this is one instruction
        // before it, which is the fourth case `Handover`'s docs said would have
        // to fetch.
        (Route::Fetch, Handover::Custodian | Handover::Primary) => format!(
            "Please run `wsp brief --session` first — your context is empty and \
             nothing has been read to you. {}",
            work_order(subject, how)
        ),
        // A claimant with no brief in its context is exactly what
        // `Handover::Running` is the wording for. An existing sentence rather
        // than a new one.
        (Route::Fetch, _) => work_order(subject, Handover::Running),
    }
}

/// The order `spawn` places: what to call the seat, where the work lives, and
/// what whatever runs there should know without having to infer it.
///
/// `WSP_PROJECT` and `WSP_TASK` go into the environment, so every pane inside
/// the seat knows what it is for without anyone having to read it off a path.
/// backend does not persist env across a restart, which is why the durable answer
/// is a claim rather than this — but for the life of the session it is exact,
/// and exactness is what the cwd heuristic lacks.
///
/// It also *strips*, which is the same job and was the missing half of it: a
/// spawned agent is a new session and must inherit none of the spawning
/// session's identity. [`crate::place::shed_env`] says which names and why, and why an
/// empty value is the only strip there is to make. Nothing else in wsp is
/// positioned to do it — this is the one function that decides what a seat's
/// occupant finds — and it fails silently when it is not done: the agent runs
/// fine and saves no transcript.
///
/// A pure function of what `spawn` resolved, so what an agent is handed can be
/// asserted without a backend to hand it to.
fn order(
    work: &Work,
    cwd: Option<&str>,
    on: Option<&str>,
    show: bool,
    agent: Option<Occupant<'_>>,
    custodian: bool,
) -> Order {
    // An agent goes in next: under the manager, no shell first (wsp-079).
    let agent_next = agent.is_some();
    Order {
        label: work.label.clone(),
        cwd: cwd.map(|c| c.to_string()),
        env: seat_env(
            agent,
            work.project.as_deref(),
            work.task.as_deref(),
            custodian,
        ),
        on: on.map(|m| m.to_string()),
        show,
        agent_next,
    }
}

/// What is about to run in a seat, when what is about to run in it is an agent.
///
/// It is a parameter rather than something [`seat_env`] works out for itself
/// because `spawn` opens seats with no agent in them at all — `wsp spawn` on a
/// bare project is a terminal in the right tree — and configuring a runtime
/// nobody is launching would be a variable in a shell somebody else is using.
///
/// `brief` is where this seat's brief will be written, for a kind that reads
/// one out of a file: see [`crate::agent_commands::Kind::brief_file`] and
/// [`brief_path`]. `None` for every other kind, for a seat with nothing to be
/// briefed about, and for a resume — [`crate::cmd_resume`] carries the argument
/// for the last of those, which was driven rather than assumed.
pub struct Occupant<'a> {
    pub kind: &'a str,
    pub brief: Option<&'a std::path::Path>,
    /// The row is a packet row and the seat takes the kind's short start: its
    /// environment half goes on with the rest.
    pub packet: bool,
    /// Where this agent may reach outside its own tree, from [`reach`].
    ///
    /// A field the caller must fill in rather than something worked out here,
    /// for `core-038`'s reason applied a second time: it is a function of the
    /// store, the task and the tree, and `resume` opens seats knowing all
    /// three. A default computed in this file would be the same two builders
    /// that have to agree, one of which would quietly hand a resumed agent a
    /// narrower world than the spawn it is continuing.
    pub reach: &'a Reach,
}

/// Everything the occupant of a seat wsp opens finds in its environment: what
/// every seat gets, and what this kind's runtime needs on top.
///
/// Here rather than inlined above because `wsp resume` opens seats too, and a
/// resumed agent that inherited the caller's session identity — or missed the
/// store it is supposed to be reading — would be a second, quieter copy of
/// every failure [`crate::place::shed`] was written for.
///
/// **The kind's half is inside this function and not composed onto it at the
/// call site, and that is `core-038`.** It was composed at the call site for a
/// month, in `spawn` and nowhere else, so `resume` opened seats with the
/// `WSP_*` half and none of the runtime's — and for opencode the runtime's half
/// is `core-020` d1's permission policy. Driven 2026-08-22 in a sandbox backend: a
/// spawned opencode stopped on `git status` and asked; the same agent, resumed
/// into the same session, ran it without asking. `core-040` has since put
/// `git status` on the read list, so re-drive that with `cargo build` — the
/// divergence is the finding, not the verb. The agent was doing the same
/// work under a different policy and nothing said so. Two builders that have to
/// agree is the defect; one builder that cannot be called without answering
/// this question is the fix, which is why `agent` is a parameter a caller must
/// say `None` to rather than a field it can leave off.
///
/// It goes on the **seat** rather than on the agent's command line, and why is
/// on [`crate::agent_commands::Kind::env`], which is also where the names in it
/// live: a module about placing work should not learn one runtime's spelling.
///
/// `custodian` is stated by the caller rather than inferred from `task` being
/// `None`, for the same reason [`Occupant`] is: a bare project workspace is a
/// seat with no agent in it and no job at all, and only the caller knows which
/// kind of nothing it opened. What it buys is `WSP_TERSE=1` — a coordinating
/// agent re-reads `brief` and `wip` several times an hour for a whole run, so
/// the two blocks `--terse` drops are paid for by every one of those readings
/// (`core-049`). The session payload is unaffected: `Depth` puts `--session`
/// above `--terse` precisely so this variable cannot strip it.
pub fn seat_env(
    agent: Option<Occupant<'_>>,
    project: Option<&str>,
    task: Option<&str>,
    custodian: bool,
) -> BTreeMap<String, String> {
    let caller: Vec<String> = std::env::vars_os().filter_map(|(k, _)| k.into_string().ok()).collect();
    seat_env_over(&caller, agent, project, task, custodian)
}

/// The `WSP_` names a seat takes from whoever spawned it: which store, and two
/// switches a person sets on a shell for everything run under it.
/// [`seat_env`]'s docs say why everything else is shed.
const WSP_KEPT: &[&str] = &["WSP_HOME", "WSP_STATE", "WSP_NO_COMMIT", "WSP_BIN", "WSP_NO_CYCLE"];

/// A `WSP_` name in the caller's environment that describes the caller rather
/// than the store — see [`seat_env`].
fn unowned(key: &str) -> bool {
    key.starts_with("WSP_") && !WSP_KEPT.contains(&key)
}

/// [`seat_env`] against the names `caller` carries, so the rule about what a
/// seat inherits can be asserted without setting the process's environment.
///
/// **Every `WSP_` name the caller carries is emptied, and then the seat sets
/// the ones it owns** (`wsp-203`). compound and the supervisor start the agent
/// as a child of this process, so whatever this process carries the agent
/// carries, and an override is the only strip. `WSP_TASK` and `WSP_PROJECT`
/// were overridden only when this seat had one, and nothing was said about the
/// rest. Measured with `ps -E` on 2026-10-06: a governor spawned from wsp-149's
/// pane started with `WSP_TASK=wsp-149`, `WSP_PROJECT=wsp`, `WSP_RUN_LIST` and
/// `WSP_RUN_GROUP` all the member's. So any verb that defaults to `WSP_TASK`
/// acted on the member's row. Everything the governor spawned was also stamped
/// as opened by the member's group (`cycle::OWNED_LIST`), and so was ended
/// when that group passed.
///
/// Shed by prefix with a kept list rather than by name, for
/// [`crate::place::shed`]'s reason: the leak is the name nobody thought to
/// list. `WSP_TERSE` is a custodian's, `WSP_SEAT_ID` is the backend's to set,
/// and `WSP_ROTATED_BY` belongs to one handover's helper. None of them is this
/// seat's unless set again below. Run ownership is not lost by this: `wsp
/// spawn` stamps it on the claim it makes itself, from its own environment,
/// before any seat sees it.
fn seat_env_over(
    caller: &[String],
    agent: Option<Occupant<'_>>,
    project: Option<&str>,
    task: Option<&str>,
    custodian: bool,
) -> BTreeMap<String, String> {
    // Shed first: everything below is something this seat is *for*, and none of
    // it collides with a name the caller's Claude Code set.
    let mut env = crate::place::shed_env();
    env.extend(caller.iter().filter(|k| unowned(k)).map(|k| (k.clone(), String::new())));
    // The store next, then what this seat is for — the latter wins if someone
    // has both, which is right: it is more specific.
    env.extend(
        util::store_env().into_iter().filter_map(|(k, v)| v.as_str().map(|v| (k, v.to_string()))),
    );
    if let Some(p) = project {
        env.insert("WSP_PROJECT".into(), p.to_string());
    }
    if let Some(t) = task {
        env.insert("WSP_TASK".into(), t.to_string());
    }
    if custodian {
        env.insert("WSP_TERSE".into(), "1".into());
    }
    // The build shims, first on the seat's PATH, so a build is throttled and
    // held to one per tree whoever types it (`wsp-331`).
    env.extend(crate::throttle::seat_env());
    // The kind's own, last, so a runtime that needs configuring gets it and
    // every seat that does not is byte-for-byte what it was.
    if let Some(a) = agent {
        env.extend(crate::agent_commands::of(a.kind).env(a.brief, a.reach));
        if a.packet {
            env.extend(crate::agent_commands::of(a.kind).short_start_env());
        }
    }
    env
}

/// Who is spawning, as the new seat's record will name it: the seat this
/// process is standing in, and the scope that seat governs when it governs
/// one (`wsp-249`). `None` for a spawn run from no seat — a person at a shell,
/// or a run step, which `cycle::launch` starts with nobody's seat on purpose.
///
/// The caller's seat is [`cmd_agent::my_pane`], the reading `wsp say` and
/// `wsp ask` take, and its scope is [`crate::place::governs`], the one that
/// decides whether a seat is a governor everywhere else. So a member that
/// spawns is recorded with a `null` scope, and stays an `agent` in `wip`:
/// only a governor's spawn makes a helper.
pub fn spawner(governors: &BTreeMap<String, Value>, caller: Option<&str>) -> Option<Value> {
    let seat = caller.filter(|s| !s.is_empty())?;
    // The primary interface spawns at the person's word and governs nothing,
    // so what it starts is nobody's helper: recorded like a member's spawn,
    // the seat said and the scope null, and drawn where its own work puts it.
    let scope = crate::place::governs(governors, &Seat::new(seat)).filter(|s| !crate::governors::is_primary(s));
    Some(json!({ "seat": seat, "scope": scope }))
}

/// Write [`spawner`]'s answer against the seat it opened, and on the claim it
/// made there when it made one. The seat's record is what `wip` reads; the
/// claim's copy is what follows the work to another seat when this one is
/// taken away (`Store::spawned` says why both).
///
/// Written when it is `None` too: a seat id can be reused, and nobody's spawn
/// must not read as the helper that last stood there.
pub fn record_spawner(store: &Store, seat: &Seat, claimed: Option<&str>, by: Option<&Value>) {
    store.locked(|| {
        store.set_spawned(seat.as_str(), by);
        let Some(task) = claimed else { return };
        let Some(mut claim) = store.claims().get(task).cloned() else { return };
        let Some(o) = claim.as_object_mut() else { return };
        match by {
            Some(v) => o.insert("spawned_by".into(), v.clone()),
            None => o.remove("spawned_by"),
        };
        store.set_claim(task, claim);
    });
}

/// An agent's directory, or why it may not start: one is required, and it
/// must be a project's root or a tree beneath one (`<trunk>/.worktrees/<id>`).
///
/// **Refused rather than inherited** (`wsp-219`). With no directory, compound
/// starts the agent where wsp was called from, which for the daemon's tick is
/// `/`. Anywhere outside a project is a folder Claude Code may never have been
/// told to trust, and its prompt's default exits the agent on the Enter that
/// submits the order. Saying so here costs one line. Letting it through cost a
/// seat that opened, took nothing and closed, reported as a missing socket.
fn grounded(index: &Index, cwd: Option<&str>) -> Result<String, String> {
    let why = "an agent started outside a project lands behind Claude Code's folder-trust prompt, \
               whose default is \"No, exit\"";
    let Some(cwd) = cwd else {
        return Err(format!(
            "no directory to start the agent in, so it would inherit the caller's - {why}. \
             Give the project a root, or name a project for the list's rows"
        ));
    };
    let here = util::real(cwd);
    let inside = index.projects.iter().flat_map(|p| p.roots.iter()).any(|root| {
        let root = util::real(root);
        here.starts_with(&root)
            || here
                .ancestors()
                .find(|a| a.file_name().is_some_and(|n| n == cmd_checkout::WORKTREES))
                .and_then(|w| w.parent())
                .is_some_and(|trunk| root.starts_with(trunk))
    });
    match inside {
        true => Ok(cwd.to_string()),
        false => Err(format!("{cwd} is not a project root or a tree of one - {why}")),
    }
}

/// Where a spawn is going: this machine unless `--on` says otherwise.
///
/// Asked, never inferred. There is no scheduler and no load model here on
/// purpose — auto-placement hides the thing you most want to see — and the
/// default is this machine so every existing caller and script keeps exactly
/// the behaviour it had.
///
/// A machine that is not in the store is a typo, and worth saying so rather
/// than letting it become a socket error about a path nobody typed. A machine
/// that is in the store but not answering is a different sentence, and carries
/// what the daemon last saw, because "why can I not spawn on mb2" is answered
/// by that line and nothing else.
fn placement(store: &Store, args: &Args) -> Result<Option<String>, String> {
    let Some(name) = args.get("on") else { return Ok(None) };
    let Some(m) = store.machine(&name) else {
        let known: Vec<String> = store.machines().into_iter().map(|m| m.name).collect();
        return Err(match known.is_empty() {
            true => format!("no machine `{name}` — this seat has none. wsp machine add <name> <ssh-target>"),
            false => format!("no machine `{name}` — there is {}", known.join(", ")),
        });
    };
    if !m.is_active() {
        return Err(format!("`{name}` is retired — wsp machine set {name} status=active"));
    }
    match store.machine_live(&name) {
        // Connected is not ready, but `--on` works before the proof (section 7):
        // the one thing refused here is a wire that cannot work, naming both
        // numbers, because a seat started at the wrong version is not
        // recoverable by waiting.
        Some(l) if l.reachable => match crate::far::readiness(&l, crate::place_compound::wire_version()) {
            crate::far::Readiness::Mismatch { seat, oldest, far } => {
                Err(crate::far::Readiness::mismatch_words(&name, seat, oldest, far))
            }
            crate::far::Readiness::NoWire(why) => Err(format!(
                "`{name}` is connected but its compound-sup gave no wire version{}",
                if why.is_empty() { " yet".to_string() } else { format!(" — {why}") },
            )),
            _ => Ok(Some(m.name)),
        },
        Some(l) if !l.error.is_empty() => Err(format!("`{name}` is not answering — {}", l.error)),
        Some(_) => Err(format!("`{name}` is not answering yet")),
        None => Err(format!(
            "`{name}` has no tunnel — is `wsp daemon` running? Nothing has reported on it"
        )),
    }
}

/// Copy one row's tree to `machine` and return the far path it landed at.
///
/// The record of the copy (`treecopy`) is written on the seat, and a copy that
/// does not match by hash leaves nothing there. Refused when the row is already
/// copied: a second copy over the agent's tree is the one thing that loses work.
fn copy_up(store: &Store, machine: &str, row: &str, tree: &str) -> Result<String, String> {
    let m = store.machine(machine).ok_or_else(|| format!("no machine `{machine}`"))?;
    if m.exec_dir.is_empty() {
        return Err(format!("{machine} has no exec_dir — wsp machine set {machine} exec_dir=…"));
    }
    let tree = util::expand(tree);
    let trunk = crate::cmd_checkout::trunk(&tree)
        .and_then(|t| crate::cmd_checkout::trunk_branch(&t))
        .ok_or_else(|| format!("cannot tell which branch is the trunk of {}", tree.display()))?;
    let remote = crate::treecopy::Remote::of_machine(store, &m, &m.exec_dir);
    let rec = crate::treecopy::Copy::new(store, remote, row, &tree).copy_up(&trunk)?;
    eprintln!("wsp: {}", rec.line());
    Ok(rec.far_tree)
}

/// Which tier the agent is to be started at, checked before anything is opened.
///
/// **Stated when somebody states it, and otherwise inferred from where the work
/// sits — out loud.** `--model` and `--effort` are the whole vocabulary, and one
/// word of it means the spawner is stating the tier; a spawn that says neither,
/// onto work with a filled seat above it, starts at [`GOVERNED_MODEL`] and
/// [`GOVERNED_EFFORT`] and prints that it did. Ed, 2026-08-25, `wsp-058` d6.
///
/// That is inside d1's line rather than across it, and the line is not
/// [`placement`]'s: **placement stays asked-never-inferred, tier is
/// inferred-but-printed-and-overridable**, which is what that decision put on
/// each of them. Nor does it unpark the router d4 stood down — nothing per-task
/// is estimated here, no field was added and the task's prose is not read. The
/// one thing inferred is a structural fact the store already holds, and
/// [`governed`] carries the rest of the argument for it.
///
/// [`agent_commands::Kind::tier`] holds why the words are checked at all, and
/// [`agent_commands::EFFORTS`] why `--effort` is the one to reach for first.
///
/// What is decided *here* is only where and whether:
///
/// - **Before `place.open`.** A tier caught after the workspace exists has
///   already cost a workspace, a claim and a worktree, and now needs a
///   `wsp despawn` before it can be retyped. Nothing above this line has
///   written anything down.
/// - **Refused without `--agent`, not dropped.** `--model haiku` on a bare
///   workspace is a sentence about an agent that is never started, and a flag
///   that does nothing in silence is the failure the checking is for.
/// - **Refused when nobody will be there to unblock it.** A tier
///   [`agent_commands::Kind::unattended`] names cannot be walked away from, and
///   the default spawn is a background one — so the flag is refused unless
///   `--focus` says you are going to the pane. That check is second because it
///   is about this *spawn* and the one above it is about the words; a typo
///   should learn it is a typo before it learns anything else.
///
/// `--on <machine>` is orthogonal and stays that way: the flag states the tier,
/// and that machine's `claude` has its own version and its own settings.
fn tier(
    args: &Args,
    kind: &str,
    agent: bool,
    scope: &Scope,
) -> Result<(Option<String>, Option<String>), String> {
    let model = args.get("model");
    let effort = args.get("effort");
    // The trigger for the default is this same expression and not a second one
    // beside it: neither word stated is exactly the case that had nothing to
    // check, and it is now the case that has something to decide.
    if model.is_none() && effort.is_none() {
        return Ok(governed(args, kind, agent, scope));
    }
    if !agent {
        return Err("--model and --effort say how to start an agent — add --agent".into());
    }
    let kind = agent_commands::of(kind);
    kind.tier(model.as_deref(), effort.as_deref())?;
    if !args.has("focus") {
        if let Some(why) = kind.unattended(model.as_deref()) {
            return Err(why);
        }
    }
    Ok((model, effort))
}

/// Flags added to a seat's argv go before the `--` that opens its order, never
/// after it, where they would be read as the order's words.
fn add_before_order(argv: &mut Vec<String>, extra: Vec<String>) {
    let at = argv.iter().position(|a| a == "--").unwrap_or(argv.len());
    argv.splice(at..at, extra);
}

/// What `--kind attention` needs that no other kind does (wsp-330), refused
/// before a seat is opened: a backend that can start it, a plain member's row
/// that opted in with `attention:` in its `## Packet`, and a command to end at.
fn attention_gate(store: &Store, args: &Args, kind: &str, task: Option<&str>) -> Result<(), String> {
    let how = agent_commands::of(kind);
    if how.program().is_none() {
        return Ok(());
    }
    if args.has("verify") || args.has("govern") || args.has("leg") || args.has("piece") {
        return Err(format!("--kind {kind} runs a plain member's row, not a verifier, a leg, a piece or a governor"));
    }
    let Some(t) = task.and_then(|t| store.find_task(t)) else {
        return Err(format!("--kind {kind} runs a row: `wsp spawn <task> --agent --kind {kind}`"));
    };
    crate::cmd_attend::opt_in(&t).map(|_| ())
}

/// The tier a spawn onto governed work starts at, when nobody said otherwise.
///
/// Sonnet because d5 *measured* it: `wsp-061` ran an unattended sonnet agent
/// through the whole harness on render-076 — claimed, stayed in its own tree,
/// read commit-help and took the right branch of it, verified, installed, swept
/// nothing of anybody else's — so the capability question was answered before
/// this default was written. It is also the tier
/// [`agent_commands::Kind::unattended`] has nothing to say about, which is the
/// same measurement from the other end: haiku panes open in manual mode and a
/// default that opened one would be a fleet of agents stopped at their first
/// permission prompt.
const GOVERNED_MODEL: &str = "sonnet";

/// Medium because effort is the cheaper knob — the same capability class for
/// less spend, and no failure mode a model change would not add worse. d1's
/// second consequence, applied to the flat default rather than to a router.
const GOVERNED_EFFORT: &str = "medium";

/// Where a piece of work sits, for the one question [`governed`] asks of it.
///
/// The four arguments [`crate::governors::seat_for`] takes, carried in rather than
/// looked up. `place_work` has a store and has read all of this by the time it
/// calls [`tier`]; reaching for one *here* would cost the property that makes
/// every refusal above checkable — a function you can put four literals into
/// and read an answer out of, with no store, no seat and no backend.
struct Scope<'a> {
    /// `governors/`, as [`crate::store::Store::governors`] reads it.
    governors: &'a BTreeMap<String, Value>,
    /// The project tree, for the ancestor half of the walk.
    index: &'a Index,
    /// The **running** worklist this work is a member of, which is the front of
    /// the walk and `None` in the ordinary state where nothing is running. See
    /// [`crate::governors::seat_for`], which is where that ordering is argued.
    list: Option<&'a str>,
    /// The work's project, or `None` for work that has none.
    project: Option<&'a str>,
}

/// The default: work with a seat above it starts cheap, and is told so.
///
/// **A flat default at the spawn, not the per-task router `wsp-058` d4
/// parked.** No complexity estimate, no new field on a task, no reading of the
/// prose. The sole inference is whether the work has a filled seat above it,
/// which is [`crate::governors::seat_for`]'s existing walk over the running list, the
/// project and its ancestors — the same walk a raised hand takes, so a spawn
/// routes down exactly where a hand would route up.
///
/// **The printing is the load-bearing half.** A default that swapped the tier
/// in silence would be the `--effort` warning failure that
/// [`agent_commands::Kind::tier`] was written against — a session that ran at
/// one tier and was recorded at another — and the whole licence d1 gave was for
/// a tier that is *inferred, printed and overridable*. So the sentence is
/// printed from inside this function rather than by the caller: there is no way
/// to take the inference without it.
///
/// Four things it does not fire on, and each is a decision rather than a guard.
///
/// - **Nothing to start.** A bare `wsp spawn <task>` opens a terminal and
///   claims the work; no agent runs, so there is no tier, and a tier recorded
///   against a claim nobody started would be a record of something that did not
///   happen.
/// - **`--govern`.** A seat sequences, reviews and writes the notes, and d5's
///   measured residue of a cheap tier was precisely that work — no review note,
///   and the change description left in an overview that is then injected into
///   every later spawn on the task. The seat is the worst place in the fleet to
///   route down: workers cheap, seats on the settings tier.
/// - **A kind with no vocabulary for these words.** `sonnet` is Claude Code's
///   spelling and [`agent_commands::Plain`] passes no tier on at all, so a
///   default sent to one of those kinds would be wsp saying it started `codex`
///   on sonnet and starting it on whatever codex defaults to. It declines
///   rather than refuses — a tier nobody typed may never be the reason a spawn
///   fails, and the way to say sonnet to a kind that spells it differently is
///   still to type it.
/// - **Ungoverned work.** No seat anywhere above it is the ordinary state and
///   reads as today's behaviour exactly: nothing added to the command line,
///   nothing written to the claim, nothing printed.
///
/// The trigger is **where the work sits and not who typed the spawn**, which is
/// the wider of the two readings and was chosen knowing what it widens: a spawn
/// Ed types at the panel onto `wsp` or `compound` defaults to sonnet too,
/// because governed territory is fleet work whoever opened it and `--model` is
/// there for the exception.
fn governed(args: &Args, kind: &str, agent: bool, scope: &Scope) -> (Option<String>, Option<String>) {
    let unstated = (None, None);
    if !agent || args.has("govern") {
        return unstated;
    }
    if agent_commands::of(kind).tier(Some(GOVERNED_MODEL), Some(GOVERNED_EFFORT)).is_err() {
        return unstated;
    }
    let Some(seat) = crate::governors::seat_for(scope.governors, scope.index, scope.list, scope.project, None)
    else {
        return unstated;
    };
    // On stderr, and not through `Paint`: the `--json` form of this command
    // prints an object on stdout that a caller parses, and a dim line in front
    // of it would break the one reader that cannot skip it. This is the same
    // channel `spawn` already says "no tree of its own for …" on, and for the
    // same reason — it is news about what was done, not a failure.
    eprintln!(
        "wsp: starting at {GOVERNED_MODEL}, {GOVERNED_EFFORT} effort — \
         {} has a seat above this work. --model or --effort states your own",
        seat.scope
    );
    (Some(GOVERNED_MODEL.to_string()), Some(GOVERNED_EFFORT.to_string()))
}

/// How long the caller is prepared to wait, in three numbers and a clock.
///
/// A struct rather than three constants for the reason `place_backend::Backend`
/// gives about its own: every one of these was set by a failure, and a test that
/// has to sit through two real seconds to check what happens after two seconds
/// is a test nobody runs. [`Patience::default`] is what the CLI uses.
struct Patience<'a> {
    /// How long to give the agent to become ready for input, having started.
    ///
    /// A cold Claude Code measured four seconds to readiness on this machine;
    /// backend's own default for the same wait is thirty. What "started" means,
    /// what has to be retried to get there and how long any of it takes are the
    /// backend's, and live in `place_backend` — this is only how long the caller
    /// is prepared to wait.
    ///
    /// **Sixty since `wsp-252`.** A compound seat now reads ready at its own
    /// `SessionStart` rather than at the first idle frame, and two seats on
    /// 2026-10-08 took thirty-one seconds to fire it — a thirty-second wait
    /// would have failed both a second early, where before they failed later
    /// with their orders typed and unsent. Paid only by a start that slow.
    ready: Duration,
    /// How long a turn has to start, once the work order has been sent.
    ///
    /// **Measured against a live backend 0.8.0 and a live Claude Code on
    /// 2026-08-18**, three runs of the loop below in a workspace of its own: the
    /// prompt was accepted and left sitting in the composer every time, and a
    /// return pressed at 5.1s started the turn in **0.15s**. So the number this
    /// has to be bigger than is not how long an agent takes to answer, it is how
    /// long Claude Code takes to *draw the composer that can be submitted into*
    /// — pressed at 2.0s, before the TUI had replaced the shell on screen, the
    /// return was swallowed exactly as the first one had been, and the seat sat
    /// idle for the twenty seconds that followed.
    ///
    /// Five seconds is above the widest reading of that window and below the
    /// point where a spawn feels stuck.
    ///
    /// It used to be paid on every spawn, which on that evening was the whole
    /// cost of the defect. It is now paid by a spawn that has already been told
    /// the turn did not start and is confirming a submit, because a backend that
    /// reports [`Refusal::NotTaken`] has done this wait already and
    /// [`hand_over`] does not repeat it. A healthy handover through backend pays
    /// one `agent.get` and no sleep at all.
    taken: Duration,
    /// How many times to press submit again on a work order that arrived and
    /// was not taken.
    ///
    /// Bounded because pressing it is not free — a submit into an agent that
    /// *is* working goes in as an empty line — and because a second failure is
    /// evidence about the seat rather than about the keystroke. Two because a
    /// press can be lost the same way the first submit was: one is what the
    /// measurement above needed, and the spare is for the case where the
    /// composer was still a tenth of a second away.
    nudges: u32,
    /// How often to ask.
    poll: Duration,
    /// How long a seat has to go on looking empty before that is a death rather
    /// than a gap in what the backend can see.
    ///
    /// Two seconds is three times the longest gap measured — 620ms from
    /// `agent.start` to a named agent, recorded on 2026-08-17 — and it is only
    /// ever paid by a spawn that has genuinely failed, because one reading of a
    /// live agent clears it.
    gone: Duration,
    /// How many further starts a seat gets when the first one does not survive.
    ///
    /// **What this retries is a start, and never a work order.** The three
    /// failures [`hand_over`] can end in all leave the same ambiguity — no turn
    /// running, and possibly a work order sitting in a composer — and the only
    /// safe answer to that is a fresh agent, which backend has no verb for: its
    /// one way to end an agent is `pane.close`, which takes the seat with it.
    /// So a handover that failed is reported and not retried, and what is
    /// retried is the case where the seat is already empty because the agent
    /// died on its way up. That is the case Ed measured on 2026-08-18 and the
    /// one an overloaded API keeps producing.
    ///
    /// Two, and the number is a judgement rather than a measurement, which is
    /// worth saying plainly because the numbers above are measurements. The rate
    /// this used to be calibrated against cannot be read any more: the
    /// 2026-08-18 sightings are a wsp fault (robustness-083's `done` agent,
    /// which could not be told anything at all) and an API fault added together,
    /// in a proportion nobody can now recover. With 083 fixed this is the rare
    /// residue rather than the common case, so it is set to cost little and
    /// catch the easy half.
    attempts: u32,
    /// How long to wait before starting again, multiplied by [`Patience::steeper`]
    /// each time.
    ///
    /// Backoff rather than an immediate retry because the fault it answers is an
    /// overloaded API — six sessions opening inside thirty seconds failed and the
    /// same six spaced out succeeded — and an immediate retry is another
    /// connection into the same overload. Three seconds and then nine bounds the
    /// added wait on a spawn that is going to fail anyway at twelve, which is
    /// under the thirty [`Patience::ready`] already spends.
    backoff: Duration,
    /// What each backoff is multiplied by. Three, so two attempts span an order
    /// of magnitude rather than doubling into the same overload.
    steeper: u32,
    /// How long to wait for a seat to be able to hold an agent again.
    ///
    /// **This wait is the retry, and it is a wait rather than a call.** backend
    /// refuses `agent.start` into a pane while `is_agent_terminal()` holds, and
    /// the agent *name* outlives the process, so a seat whose agent has died is
    /// briefly one that will answer `TargetBusy`. There is no verb to clear it:
    /// `pane.release_agent` is a no-op for exactly this case
    /// (`is_official_agent_source("backend:claude", "claude")` is true and the
    /// handler returns early), and `pane.clear_agent_authority` drops the hook
    /// authority without touching the name.
    ///
    /// What does clear it is `agent.get`, which calls
    /// `reconcile_managed_agent_target` before it answers — so the polling
    /// [`Place::state`] already does is itself what re-arms the seat. Waiting
    /// for [`State::Empty`] is therefore both the test and the mechanism, and it
    /// is the same reading that tells `available_shell_name` the pane's
    /// foreground is a shell again.
    ///
    /// A seat that has not emptied inside this is one holding an agent that is
    /// alive and not working, which is the case this must not retry into: it
    /// stops and reports. Five seconds against the 620ms backend was measured
    /// taking to notice an agent at all.
    rearm: Duration,
    /// What time it is, and how to wait for the next look.
    ///
    /// Handed in rather than read, and this line was written by a flaky test
    /// rather than by taste. The throttle below is *per elapsed second* — ask
    /// the runtime once per [`Patience::gone`], because asking it is a
    /// subprocess — and a test that counts the asks in a fixed number of polls
    /// is measuring the machine's load, not the rule. It passed alone and failed
    /// under the full suite, which is the worst way for a test to be wrong:
    /// three agents building beside it stretched two hundred polls over enough
    /// wall-clock for a ninth ask.
    ///
    /// So the clock is a parameter and the test drives it, which makes the bound
    /// exact arithmetic instead of a guess about scheduling. The same seam the
    /// handbook asks for everywhere else: what value would have to be passed in
    /// for this to be testable?
    ///
    /// It carries the sleep as well as the reading, which is robustness-054's
    /// correction: a test that drove the clock and left the sleep behind still
    /// had to set `poll` to zero to be fast, so the loop under test was not the
    /// loop that runs. [`util::Clock`] holds the whole argument, and
    /// `place_backend::Backend` waits through the same one.
    clock: &'a dyn Clock,
}

impl Default for Patience<'static> {
    fn default() -> Patience<'static> {
        Patience {
            // Stretched with the load (`wsp-335`): see `throttle::readiness_scale`.
            ready: Duration::from_millis(60_000) * crate::throttle::readiness_scale_now(),
            taken: Duration::from_millis(5_000),
            nudges: 2,
            poll: Duration::from_millis(150),
            gone: Duration::from_millis(2_000),
            attempts: 2,
            backoff: Duration::from_millis(3_000),
            steeper: 3,
            rearm: Duration::from_millis(5_000),
            clock: &util::Wall,
        }
    }
}

/// Whether this thread's test asked for a quick spawn ([`tests::quick`]): the
/// press windows of `agent_commands::pressing` follow it too.
#[cfg(test)]
pub fn quick_test() -> bool {
    tests::QUICK.with(|q| q.get())
}

/// What `place_work` waits with: [`Patience::default`], and in a test that asks
/// for it ([`tests::quick`]) the same loops with nothing to wait for, so a spawn
/// whose order is dropped can be driven through its whole retry in a moment.
fn spawn_patience(far: bool) -> Patience<'static> {
    let mut p = Patience::default();
    // A far machine starts slower (wsp-475: an older i5, auth over the wire, was
    // at its prompt after the sixty seconds had run out): ninety, stretched with
    // the load the same way. If even that runs out the order is owed to the first
    // prompt (`repair::owe_first_order`), not dropped.
    if far {
        p.ready = Duration::from_millis(90_000) * crate::throttle::readiness_scale_now();
    }
    #[cfg(test)]
    if tests::QUICK.with(|q| q.get()) {
        return Patience {
            ready: Duration::from_millis(20),
            taken: Duration::ZERO,
            poll: Duration::from_millis(1),
            gone: Duration::from_millis(5),
            attempts: 0,
            backoff: Duration::ZERO,
            rearm: Duration::from_millis(5),
            ..p
        };
    }
    p
}

/// Wait until the agent in a seat will take a sentence.
///
/// **Not until it is idle**, which is the first trap this walked into: backend
/// reports `agent_status: idle` while an agent is still drawing its banner, and
/// refuses a prompt in that window. `will_take_a_prompt` is the port's single
/// answer to the question every `state == "idle"` caller is actually asking, so
/// this is the one reading and there is nothing left here to get wrong.
///
/// **An empty seat is not a death, which is the second, and it cost a night.**
/// This used to return on the first empty reading, arguing that the agent
/// existed when `start` returned so nothing in it now meant it had stopped. Both
/// halves of that were wrong at once: `start` was coming back inside the launch
/// window (see `place_backend::start`), and even with that fixed, one blind read
/// from one backend is a thin thing to end somebody's spawn on. It failed open
/// every time — a claimed task, a live agent, and no work order — and it was
/// only ever caught by a person watching the pane.
///
/// So an absence has to persist for [`Patience::gone`], and the kind gets a
/// veto. The
/// asymmetry in [`agent_commands::Kind::running`] is the point: it can say *this
/// agent is alive, keep waiting* and it cannot say *it is dead, stop now*,
/// because its registry is written a moment after the agent starts and "not yet"
/// and "never" look identical there. What that buys is a spawn that survives a
/// backend which cannot see, and still fails in two seconds rather than thirty
/// when the start really did fail.
fn wait_ready(
    place: &dyn Place,
    how: &dyn agent_commands::Kind,
    spawn: &crate::agent_commands::Spawn,
    kind: &str,
    wait: &Patience,
) -> Result<(), String> {
    let seat = spawn.seat;
    let now = || wait.clock.now();
    let deadline = now() + wait.ready;
    let mut empty_since: Option<Instant> = None;
    // An order on the command line has no composer to wait for: the session
    // opens and starts the turn by itself, so for a kind that says so ready is
    // that turn running (`wsp-476`), watched to the same deadline. Idle here is
    // the window before it starts, and a folder-trust prompt reads blocked.
    let by_turn = spawn.order.is_some() && how.order_in_args() && how.turn_marks_ready();
    // Under a host with events (`WSP_HOST=manager`) the start is judged by
    // them, never by a state read (wsp-037): one just after `seat.started` is
    // not yet true, and every seat the manager started was taken for dead,
    // stopped and started again at epoch 2. Events that cannot be heard say
    // nothing of the seat, which `seat.started` already said runs.
    if let Some(up) = place.await_up(seat, by_turn, wait.ready) {
        return match up {
            Ok(crate::place::Up::Ready) => Ok(()),
            Ok(crate::place::Up::Stopped) => Err(format!("{kind} started and then stopped in {seat}")),
            Ok(crate::place::Up::Unready) => Err(never_ready(kind, wait.ready, "no seat.started heard")),
            Err(e) => {
                eprintln!("wsp: {kind} started in {seat}; its first turn was not heard: {e}");
                Ok(())
            }
        };
    }
    loop {
        let read = place.state(seat);
        let saw = match &read {
            Ok(s) => format!("{s:?}"),
            Err(e) => format!("no answer: {e}"),
        };
        match read {
            Ok(s) if by_turn && s.turn_in_flight() => return Ok(()),
            Ok(s) if !by_turn && s.will_take_a_prompt() => return Ok(()),
            Ok(State::Empty) | Ok(State::Gone) => {
                let since = *empty_since.get_or_insert_with(now);
                if now().saturating_duration_since(since) >= wait.gone {
                    match how.running(spawn) {
                        // Alive, and the backend simply cannot see it. Start the
                        // clock again rather than clearing it, so the runtime is
                        // asked once per `gone` and not once per poll.
                        Some(true) => empty_since = Some(now()),
                        _ => return Err(format!("{kind} started and then stopped in {seat}")),
                    }
                }
            }
            // The seat itself, rather than what is in it. Nothing is coming back
            // from a pane that has been closed.
            Err(Refusal::NoSeat(_)) => return Err(format!("{seat} is gone")),
            // A refusal is not a verdict while there is time left: a backend that
            // did not answer this poll may answer the next.
            Ok(_) | Err(_) => empty_since = None,
        }
        if now() >= deadline {
            return Err(never_ready(kind, wait.ready, &format!("last read {saw}")));
        }
        wait.clock.rest(wait.poll);
    }
}

/// The line a start that ran out of [`Patience::ready`] fails with (wsp-087):
/// the sentence every reader matches on, then the wait that ran out and what
/// was last seen of the seat, so "never ready" after 67 s reads as a timeout
/// of a known length and not as a death.
fn never_ready(kind: &str, ready: Duration, saw: &str) -> String {
    format!("{kind} started but never became ready for input within {} s ({saw})", ready.as_secs())
}

/// The key `seat.spawn` carries for a row: the row's id and the number of
/// seats the row has already had, so every spawn of the same row is a new key.
/// The count is the seat starts its log records: a member's `claimed by pane`
/// lines and a leg's or piece's `started by pane` (what
/// `cmd_attempts::attempts_of` reads its attempts from, which a lower component
/// may not call). Read **before** this spawn writes its own start, so a row's
/// first seat is attempt 0 and a row reopened after one ended seat is attempt 1
/// (wsp-040: counting the leg lines alone keyed every member seat after a
/// reopen at attempt 0, and the manager refused it as a key that already ran).
/// `None` for a seat with no row (a bare shell, a rotation without a task): the
/// host then keys it by its own freshly minted seat id at attempt 0, which no
/// other spawn can share.
///
/// **`row` is a row's id, and it is looked up as one** (`wsp-941`). This used
/// `find_task`, which falls through to a title search, and `rotate_as` passed
/// a scope here until `wsp-1036`. retro-11b's governors cpd-1082 and cpd-1097
/// went out keyed `wsp-928/0` and `wsp-928/1` because that row's title named
/// the run. The manager's fold bound each pane to wsp-928 and took a claim on
/// it, so `wsp say` scoped the governor's words to that row. With an exact
/// lookup, a name that is not a row's id gets no key, and the host keys the
/// seat by its own id.
fn spawn_key(store: &Store, row: Option<&str>) -> Option<crate::place::Key> {
    let t = store.task(row?)?;
    let attempt = t.section("Log").map_or(0, |log| log.lines().filter(|l| seat_start(l)).count()) as u32;
    Some(crate::place::Key { row: crate::place::RowId(t.id.clone()), attempt })
}

/// Whether a log line records a seat starting on the row: `- <date> claimed by
/// pane …`, `- <date> leg <name> started by pane …` or `- <date> piece <n>
/// started by pane …`. The sentence only, so a note quoting one is not one.
fn seat_start(line: &str) -> bool {
    let Some(rest) = line.trim_start().strip_prefix("- ") else { return false };
    let Some((_, said)) = rest.split_once(' ') else { return false };
    let head = said.split(" · ").next().unwrap_or("");
    if head.starts_with("claimed by pane ") {
        return true;
    }
    let seat_line = head.strip_prefix("leg ").or_else(|| head.strip_prefix("piece "));
    seat_line.and_then(|h| h.split_once(' ')).is_some_and(|(_, said)| said.starts_with("started by pane "))
}

/// The key of an agent started into a seat with no row (a governor's: a
/// reseat or a rotation): the seat's own freshly minted id at attempt 1.
///
/// **Not attempt 0, which is the bare shell `open` ran there** (`wsp-036`):
/// under a manager that shell is the seat's `seat.spawn` keyed `<seat>/0`, and
/// the agent that replaces it under the same key is refused `Duplicate`, which
/// is every keyless start into an opened seat. Named after the seat, so the
/// fold claims no row for it (`wsp-029`); a retry is attempt 2, and so on.
fn seat_key(seat: &Seat) -> crate::place::Key {
    crate::place::Key { row: crate::place::RowId(seat.to_string()), attempt: 1 }
}

/// Start an agent in a seat, and try again if it does not survive the attempt.
///
/// **The retry this task asked for, and the whole of the argument for why it is
/// here and not one step later.** `spawn` reports success on its own records
/// rather than on the far side's state — that is the house failure and this file
/// is where it lives — and `fork-015` closed the detection half: backend now waits
/// for the turn and wsp knows when a work order did not land. What was left was
/// the recovery, and the recovery is only safe for one of the two failures.
///
/// **A failed handover is not retried, deliberately.** All three ways
/// [`hand_over`] can end leave the same ambiguity — no turn running, and a work
/// order that may be sitting in a composer — so the only retry that could not
/// duplicate it is a fresh agent. backend has no verb for that: `pane.close` is
/// the one thing that ends an agent and it takes the seat with it, and re-opening
/// a seat means rebinding a claim, which is `cmd_agent`'s and is not paid for by
/// a transient fault. So that case reports, names the agent it could not reach,
/// and exits non-zero exactly as it did.
///
/// **A start that did not survive is retried, and that is the measured case.**
/// The agent died on its way up — six of six on 2026-08-18, an overloaded API
/// opening six model connections inside thirty seconds — leaving a seat with a
/// shell in it and nothing to duplicate into. Backoff is the answer to that
/// fault by construction rather than by hope.
///
/// The order of the two waits below is what makes it safe. [`re_arm`] runs
/// *before* the next start and refuses to proceed while anything is still in the
/// seat, so this can never start a second agent beside a first one that was
/// merely slow — and that same wait is what clears backend's stale agent name; see
/// [`Patience::rearm`].
///
/// The name is reused across attempts rather than freshened, which is a decision
/// and not an oversight. `agent_commands::mint` is deterministic on purpose — the
/// same string at `agent.start`, in a failed spawn's recovery sentence, and to
/// anything later addressing the session channel — and a per-attempt suffix would
/// cost all three to dodge a `DuplicateName` that only fires while the seat has
/// not cleared, which is the condition [`re_arm`] already refuses to start under.
fn start_agent(
    place: &dyn Place,
    how: &dyn agent_commands::Kind,
    spawn: &crate::agent_commands::Spawn,
    agent: &Agent,
    kind: &str,
    wait: &Patience,
) -> Result<(), String> {
    let seat = spawn.seat;
    let mut backoff = wait.backoff;
    // A re-start after a start that did not survive is a new agent, so it is a
    // new key: the manager refuses a stopped key as `duplicate` (6.2 group 3).
    // Built once per pass, never per send, so the host's one reopen resends it.
    let mut agent = agent.clone();
    let mut ran = None;
    for left in (0..=wait.attempts).rev() {
        let why = match place
            .start(seat, &agent)
            .map_err(|e| e.to_string())
            .and_then(|()| wait_ready(place, how, spawn, kind, wait))
        {
            Ok(()) => return Ok(()),
            Err(why) => why,
        };
        if let Some(said) = refused_again(&mut ran, &why) {
            return Err(said);
        }
        if left == 0 {
            return Err(why);
        }
        // Said before the wait rather than after it, so a person watching a
        // spawn that has gone quiet knows what it is waiting for. The seat is
        // named because a spawn that retries is a spawn somebody will go and
        // look at.
        eprintln!("wsp: {kind} did not start in {seat}: {why}");
        if let Err(stuck) = re_arm(place, seat, wait) {
            return Err(format!("{why}, and {stuck}"));
        }
        eprintln!("wsp: trying {seat} again in {}s", backoff.as_secs());
        if let Some(key) = agent.key.as_mut() {
            key.attempt += 1;
        }
        wait.clock.rest(backoff);
        backoff *= wait.steeper;
    }
    // Unreachable: the loop runs at least once and every path out of it returns.
    Err(format!("{kind} was never started in {seat}"))
}

/// The key a manager refused a start under as one that already ran: `cpd-9/0`
/// out of `… Duplicate key cpd-9/0 already ran seat cpd-9 (epoch 1), which has
/// stopped` (`seat.refused`'s detail as [`crate::place::Refusal::Backend`]
/// carries it). `None` for any other failure.
fn ran_key(why: &str) -> Option<&str> {
    let (_, rest) = why.split_once("Duplicate key ")?;
    let (key, rest) = rest.split_once(' ')?;
    rest.starts_with("already ran").then_some(key)
}

/// wsp-063: a start refused as a key that already ran, refused so again under
/// the **same** key, is not tried a third time. Every retry goes out under a
/// fresh key (a row's `attempt + 1` here; a keyless seat's next attempt minted
/// by the place, `Compound::seat_key`), so the same key refused twice is a
/// retry that cannot change anything. Before this a key-less seat kept
/// `<seat>/0` on every retry and the run retried the same refused start. The
/// answer is said once, with the key, and the loop stops. `ran` is the key the
/// last start was refused under.
fn refused_again(ran: &mut Option<String>, why: &str) -> Option<String> {
    let key = ran_key(why)?;
    if ran.as_deref() == Some(key) {
        return Some(format!("{why}; refused again under key {key}, so it was not tried again"));
    }
    *ran = Some(key.to_string());
    None
}

/// Wait until a seat will take an agent again, or say why it will not.
///
/// [`State::Empty`] is a seat that exists with nothing in it, which is both the
/// condition `agent.start` needs and — because [`Place::state`] is `agent.get`,
/// and `agent.get` reconciles the managed agent before it answers — the thing
/// that brings it about. [`Patience::rearm`] carries that mechanism in full.
///
/// The failure is the interesting return. A seat that will not empty is holding
/// an agent that is alive and is not working, and starting a second agent beside
/// it is the one thing a retry must never do — so this refuses, and its caller
/// stops at reporting.
fn re_arm(place: &dyn Place, seat: &Seat, wait: &Patience) -> Result<(), String> {
    let now = || wait.clock.now();
    let deadline = now() + wait.rearm;
    loop {
        match place.state(seat) {
            Ok(State::Empty) => return Ok(()),
            // Nothing is coming back from a seat that has been closed, and a
            // retry into it would open nothing. The same reading `wait_ready`
            // takes, for the same reason.
            Err(Refusal::NoSeat(_)) => return Err(format!("{seat} is gone")),
            Ok(_) | Err(_) => {}
        }
        if now() >= deadline {
            return Err("it is still holding what failed, so it was not tried again".to_string());
        }
        wait.clock.rest(wait.poll);
    }
}

/// Hand over the work order, and come back only when a turn has started on it.
///
/// **The defect this is the whole of, and it fails open, which is why it was
/// expensive.** `tell` returns `Ok` when the backend accepted the call, and
/// `spawn` reported success on the send. What was actually happening on a
/// terminal backend is that the sentence arrived in Claude Code's composer and
/// the Enter after it was swallowed: an agent sitting idle in front of a work
/// order it has never been shown, holding a claim, and reported as a healthy
/// spawn. Ed found it by watching a pane; nothing else could have. Four of six
/// agents in one burst on 2026-08-17, three of three in a quiet moment that
/// night with the machine idle and nobody at the keyboard, after backend 0.8.0
/// had already put a wait between its own text and its own Enter.
///
/// **It is not wsp's, and that is why nothing wsp could do to its own call
/// fixed it.** Reproduced on 2026-08-18 with no wsp in the picture at all — a
/// workspace, `agent.start`, `agent.prompt` on the raw socket — three runs,
/// three sentences left sitting in the composer with the agent idle, read back
/// off the screen. What wsp owns is the half after that: noticing, and saying
/// so.
///
/// So the readiness wait is not the fix and was never missing: [`wait_ready`]
/// runs first and asks `will_take_a_prompt`, which is backend's optimistic
/// signal and goes true before the composer can take a submission. Waiting
/// longer only widens the window it is wrong in. **The only thing that settles
/// it is the agent leaving idle**, which is a fact about the agent rather than
/// a promise about the call.
///
/// **Half of that reading has since moved to the server, and the half that
/// stayed is the interesting one.** `agent.prompt` will now hold its reply until
/// the agent's status moves and refuse when it does not
/// (`place_backend::Backend::tell`), so on that backend the looking below is no
/// longer how the defect is caught — the answer arrives already knowing. What it
/// cannot answer is *why* nothing moved. backend sees a prompt delivered to an
/// agent that is genuinely idle, and that is the same picture whether the
/// composer was a moment from ready or a folder-trust modal had the keyboard
/// when the text arrived. Only the second is a thing a keystroke fixes and only
/// wsp is in a position to try, so the submit stays and this function still
/// exists. What it no longer does is *discover* the failure by waiting five
/// seconds for it.
///
/// Then the loop is what was run by hand: press submit again, look again,
/// bounded, and fail loudly rather than print a success. `Unsupported` from
/// [`Place::nudge`] ends it at once — a backend with nothing to press has
/// nothing to try — and is still a failure, because the turn did not start
/// either way. That case is `wsp spawn --on <machine>` into a session nobody
/// had logged in, which reported three lines of success on 2026-08-17 for an
/// agent that could never take a turn.
///
/// [`State::turn_in_flight`] and nothing softer is what counts as taken, and
/// robustness-083 gave that reading a name without widening it. The one that
/// asks to be let in is [`State::Blocked`] — an agent that answers a work order
/// by asking for a permission has plainly taken it — and it must stay out,
/// because the *other* thing that reads `blocked` is a folder-trust modal
/// holding the keyboard with the order still unsent behind it. Those two are
/// the same status and opposite outcomes, and the second Enter below is right
/// for one of them, so this stays strict and lets the press decide.
///
/// The cost of that strictness is the one false alarm available here: an agent
/// that takes the order, finishes the whole turn inside [`Patience::taken`] and
/// is idle again by the first look. A work order whose first act is reading a
/// brief does not, and a spawn wrongly called failed is recoverable in a way
/// that a spawn wrongly called succeeded is not.
fn hand_over(
    place: &dyn Place,
    how: &dyn agent_commands::Kind,
    spawn: &crate::agent_commands::Spawn,
    text: &str,
    wait: &Patience,
) -> Result<(), String> {
    let seat = spawn.seat;
    // What was removed here, and it is a reading rather than a line: a backend
    // that answers [`Refusal::NotTaken`] has just spent its own timeout watching
    // for the turn this used to go and look for, so the first look is skipped and
    // the submit is pressed at once. backend does that watching now
    // (`place_backend::tell`), which is why the five seconds below are no longer
    // the thing that catches the failure — they are what confirms the rescue.
    //
    // The refusal is not an error. A caller that propagated it would report the
    // one failure this function exists to recover from, and `?` here was the
    // whole of that mistake.
    let mut look = match how.tell(place, seat, text) {
        // Both deliveries look the same from here, and deliberately.
        // `Delivery::Started` is a status change of *some* kind and this
        // function is strict about which — see the paragraph above on
        // `Blocked` — so the confirmation stays wsp's own.
        Ok(_) => true,
        // `Unsubmitted` is `NotTaken` from a backend that looked, and has
        // already pressed: the loop below presses on, at its own spacing.
        Err(Refusal::NotTaken) | Err(Refusal::Unsubmitted(_)) => false,
        Err(e) => return Err(e.to_string()),
    };
    for pressed in 0..=wait.nudges {
        if look && took_it(place, seat, wait) {
            return Ok(());
        }
        // Only the first look can be skipped. After a submit nobody has watched
        // anything, and the confirmation is wsp's again.
        look = true;
        if pressed == wait.nudges {
            break;
        }
        match place.nudge(seat) {
            Ok(()) => {}
            Err(Refusal::Unsupported(_)) => {
                return Err(format!("{seat} took the work order and started nothing"))
            }
            Err(e) => return Err(format!("{seat} did not take the work order: {e}")),
        }
    }
    Err(unhanded(place, seat))
}

/// Where a work order that started no turn now sits — read off the seat where
/// the backend can read its prompt, and said as the unknown it is where not.
///
/// The unknown came first, and was earned: the first spawn to report this
/// asserted "sitting in {seat} unsent", and the composer was empty when
/// somebody looked three seconds later. Since `wsp-252` a backend that can read
/// the prompt answers it, because the guess had gone the other way ten times in
/// a day — every one of them sitting there, reported as "unsent or dropped",
/// and repaired by a return.
fn unhanded(place: &dyn Place, seat: &Seat) -> String {
    match place.typed(seat) {
        Some(true) => format!(
            "typed into {seat} and not submitted: the work order is sitting in its prompt, \
             and pressing submit again did not send it"
        ),
        Some(false) => format!("no turn started in {seat}, and its prompt is empty: the work order was dropped"),
        None => format!(
            "no turn started in {seat}: the work order went to the pane, and \
             is either sitting unsent or was dropped — wsp cannot see which"
        ),
    }
}

/// The repair for an order [`unhanded`] described, addressed to the seat.
///
/// **The seat and not the task**, which is the half of `wsp-252` a governor hit
/// first: `wsp tell compound-351 -` reaches the task's *holder*, and for a
/// verifier that is the member it is verifying, not the pane holding the order.
/// The pane id is the one name that always means the seat that failed.
pub fn repair_line(place: &dyn Place, seat: &Seat) -> String {
    match place.typed(seat) {
        Some(true) => format!("a return in {seat} sends it — `wsp peek {seat}` shows it waiting"),
        _ => format!("send it again with `wsp tell {seat} -` — that repairs either"),
    }
}

/// Whether a turn started inside [`Patience::taken`].
///
/// The same shape as [`wait_ready`]'s loop and deliberately not folded into it:
/// that one waits for an agent to become *able* to be told something, this one
/// waits for evidence that it *was*. They read the same call and mean opposite
/// things by an idle agent.
fn took_it(place: &dyn Place, seat: &Seat, wait: &Patience) -> bool {
    let now = || wait.clock.now();
    let deadline = now() + wait.taken;
    loop {
        if place.state(seat).is_ok_and(|s| s.turn_in_flight()) {
            return true;
        }
        if now() >= deadline {
            return false;
        }
        wait.clock.rest(wait.poll);
    }
}

/// Hand over the work order, and resend it once if no turn started.
///
/// The detection is [`hand_over`]'s and predates rotation; what rotation adds
/// is the retry, because the reader between detection and repair used to be a
/// person reading stderr, and the custodian's pane is exactly what rotation is
/// taking out of the loop. One resend of the *same* text, then stop — bounded,
/// because a send is not free either: worklist-010 was three copies of one
/// paragraph delivered to a seat that had queued the first. Here nothing is
/// resent unless no turn started at all, which is the evidence the order was
/// never taken; and the resend is the repair that worked on every recorded
/// failure of this shape, whether the text sat unsent in a composer or was
/// dropped outright.
fn confirm_turn(
    place: &dyn Place,
    how: &dyn agent_commands::Kind,
    spawn: &crate::agent_commands::Spawn,
    text: &str,
    wait: &Patience,
) -> Result<(), String> {
    match hand_over(place, how, spawn, text, wait) {
        Ok(()) => Ok(()),
        // Still in the prompt: a resend would put a second copy behind it.
        Err(first) if place.typed(spawn.seat) == Some(true) => Err(first),
        Err(first) => {
            eprintln!("wsp: no turn started - sending the work order once more");
            hand_over(place, how, spawn, text, wait)
                .map_err(|second| format!("{first}; resent once and {second}"))
        }
    }
}

/// Why a start that carried its first order did not end in a turn.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Unordered {
    /// No `seat.started`, and the host silent: the seat may start yet.
    Start(String),
    /// No `seat.started`, and the host answered: it refused the seat on the
    /// last attempt's key, so nothing will start in it (wsp-040).
    Denied(String),
    /// Started, and the host answered the order `order.refused`: it is not
    /// held anywhere, so it is owed to the repair tick as a tell is.
    Refused(String),
    /// Started, and no `order.acked` within the patience: the manager still
    /// holds the order and asks again under its id, so nothing is owed.
    Unanswered(String),
}

/// A seat the host refused to start in, taken down: the terminal `open` put
/// up is stopped, and when the spawn claimed the row for it (`member`) the
/// claim is released, so no seat is left standing with nothing in it and the
/// row is free to be seated again. A seat already gone is the same outcome.
fn denied(place: &dyn Place, store: &Store, seat: &Seat, member: bool) {
    match place.stop(seat) {
        Ok(()) | Err(Refusal::NoSeat(_)) => eprintln!("wsp: closed {seat}, which nothing will start in"),
        Err(e) => eprintln!("wsp: {seat} could not be closed: {e} — `wsp despawn --pane {seat}`"),
    }
    if member {
        let _ = cmd_agent::release_pane(store, seat.as_str());
        crate::lapse::seat_ended(store, seat.as_str());
        store.end_agents_in(seat.as_str());
    }
}

/// `start_agent` and `confirm_turn` in one message, under a host that has
/// events to wait by (`WSP_HOST=manager`, `docs/agent-manager.md` 4.3):
/// `seat.spawn` carries the work order as its first order, and the answer is
/// heard as `seat.started`, then `order.acked` (or `order.refused`,
/// `seat.refused`) — never read off [`Place::state`] or a screen. `None`: the
/// backend has no such host, nothing was started, and the caller goes the old
/// way (start, [`wait_ready`], [`hand_over`]).
///
/// [`Patience`] keeps its meaning. `ready` and `taken` together are how long
/// the seat and its order's ack may take, since an ack is a turn begun and so
/// readiness as well: running out of them is what "never became ready for
/// input" was, said as the event that did not come. `nudges` are presses of
/// submit on an order still unanswered, each followed by `taken` more of
/// listening. `attempts` and `backoff` retry a start the manager refused,
/// under the next attempt's key; a silent host is not retried, it is said.
fn start_ordered(
    place: &dyn Place,
    spawn: &crate::agent_commands::Spawn,
    agent: &Agent,
    kind: &str,
    text: &str,
    wait: &Patience,
) -> Option<Result<(), Unordered>> {
    let seat = spawn.seat;
    let mut agent = agent.clone();
    let mut backoff = wait.backoff;
    let within = wait.ready + wait.taken;
    let mut ran = None;
    for left in (0..=wait.attempts).rev() {
        let order = crate::place::FirstOrder { order: crate::place::new_order_id(seat), text: text.to_string() };
        let heard = match place.start_ordered(seat, &agent, &order, within)? {
            Ok(heard) => heard,
            Err(Refusal::Unreachable(why)) => return Some(Err(Unordered::Start(why))),
            Err(e) if left == 0 => return Some(Err(Unordered::Denied(e.to_string()))),
            Err(e) => {
                if let Some(said) = refused_again(&mut ran, &e.to_string()) {
                    return Some(Err(Unordered::Denied(said)));
                }
                eprintln!("wsp: {kind} did not start in {seat}: {e}");
                eprintln!("wsp: trying {seat} again in {}s", backoff.as_secs());
                if let Some(key) = agent.key.as_mut() {
                    key.attempt += 1;
                }
                wait.clock.rest(backoff);
                backoff *= wait.steeper;
                continue;
            }
        };
        return Some(heard_over(place, seat, kind, &order.order, heard, within, wait));
    }
    Some(Err(Unordered::Start(format!("{kind} was never started in {seat}"))))
}

/// [`hand_over`]'s loop on what the host said rather than on what a poll
/// reads: acked is taken, refused is said, and unanswered is pressed and
/// listened for again, `nudges` times.
fn heard_over(
    place: &dyn Place,
    seat: &Seat,
    kind: &str,
    order: &crate::place::OrderId,
    mut heard: crate::place::Heard,
    within: Duration,
    wait: &Patience,
) -> Result<(), Unordered> {
    use crate::place::Heard;
    let mut waited = within;
    for pressed in 0..=wait.nudges {
        match heard {
            Heard::Acked => return Ok(()),
            Heard::Refused(why) => return Err(Unordered::Refused(format!("{seat} did not take the work order: {why}"))),
            Heard::Unanswered => {}
        }
        if pressed == wait.nudges {
            break;
        }
        match place.nudge(seat) {
            Ok(()) => {}
            Err(Refusal::Unsupported(_)) => break,
            Err(e) => return Err(Unordered::Unanswered(format!("{seat} did not take the work order: {e}"))),
        }
        heard = match place.await_order(seat, order, wait.taken) {
            Some(Ok(h)) => h,
            Some(Err(e)) => return Err(Unordered::Unanswered(format!("{seat}'s work order went unheard: {e}"))),
            None => Heard::Unanswered,
        };
        waited += wait.taken;
    }
    Err(Unordered::Unanswered(format!(
        "{kind} started in {seat} and no order.acked came for its work order within {}s: \
         the manager holds it and asks again under its id",
        waited.as_secs()
    )))
}

/// The orders door as the spawn's first order uses it (wsp-126): `order.send`
/// and the wait for its answer. [`Stored`] is `crate::orders`; a test hands in
/// an open store.
trait FirstOrders {
    fn send(&self, seat: &wsp_store_contract::SeatId, text: &str) -> Result<wsp_store_contract::OrderId, crate::orders::Error>;
    fn answer(&self, id: &wsp_store_contract::OrderId, wait: Duration) -> Result<Option<wsp_store_contract::Order>, crate::orders::Error>;
}

/// [`FirstOrders`] through `crate::orders`, in the daemon or through the API.
struct Stored<'a> {
    store: &'a Store,
    from: wsp_store_contract::Principal,
}

impl Stored<'_> {
    /// The spawn sends as the seat it runs in, or else as the person: the two
    /// principals the API takes an `order.send` from.
    fn new(store: &Store) -> Stored<'_> {
        let from = match crate::place::my_pane() {
            Some(pane) => wsp_store_contract::Principal::Seat(wsp_store_contract::SeatId(pane)),
            None => wsp_store_contract::Principal::Person("person".into()),
        };
        Stored { store, from }
    }
}

impl FirstOrders for Stored<'_> {
    fn send(&self, seat: &wsp_store_contract::SeatId, text: &str) -> Result<wsp_store_contract::OrderId, crate::orders::Error> {
        crate::orders::send(self.store, seat, text, &self.from, true)
    }
    fn answer(&self, id: &wsp_store_contract::OrderId, wait: Duration) -> Result<Option<wsp_store_contract::Order>, crate::orders::Error> {
        crate::orders::answer(self.store, id, wait)
    }
}

/// The spawn's first order under `WSP_ORDERS=store` (wsp-126): the seat is
/// started, and its work order is an order in the store, `order.send { first:
/// true }`, which the daemon's delivery worker types into it under the
/// order's own id (`crate::deliver`). Not carried in the `seat.spawn`: the
/// orders machine takes an order only for a seat the store holds, and a seat
/// is in the store from its `seat.started`, which the fold mirrors. At the
/// manager the two are the same thing (a `seat.spawn`'s first order is
/// delivered after its `seat.started`, as an `order.deliver` is).
///
/// Nothing is owed and nothing is pressed or resent here: a refusal is the
/// machine's (`queued` again, and delivered when the seat reads idle), and
/// `failed` at its cap is the order's state, which wip and untaken read.
#[allow(clippy::too_many_arguments)]
fn start_stored(
    place: &dyn Place,
    how: &dyn agent_commands::Kind,
    spawn: &crate::agent_commands::Spawn,
    agent: &Agent,
    kind: &str,
    text: &str,
    wait: &Patience,
    door: &dyn FirstOrders,
) -> Result<(), Unordered> {
    start_agent(place, how, spawn, agent, kind, wait).map_err(Unordered::Start)?;
    order_stored(spawn.seat, kind, text, wait, door)
}

/// [`start_stored`]'s order, the seat started: sent once the store holds the
/// seat (within `ready`), then its answer awaited for as long as the old path
/// waited for a turn (`ready`, and `taken` per press it would have made).
fn order_stored(seat: &Seat, kind: &str, text: &str, wait: &Patience, door: &dyn FirstOrders) -> Result<(), Unordered> {
    use wsp_store_contract::{OrderState, Refusal as Refused, SeatId, Subject};
    let to = SeatId(seat.as_str().to_string());
    let deadline = wait.clock.now() + wait.ready;
    let id = loop {
        match door.send(&to, text) {
            Ok(id) => break id,
            // Not mirrored yet: the fold puts the seat in the store from its
            // `seat.started`, a moment after the start was heard here.
            Err(crate::orders::Error::Refused(Refused::NotFound { subject: Subject::Seat(_) }))
                if wait.clock.now() < deadline =>
            {
                wait.clock.rest(wait.poll)
            }
            Err(e) => return Err(Unordered::Refused(format!("the store did not take {seat}'s work order: {e}"))),
        }
    };
    let within = wait.ready + wait.taken * (wait.nudges + 1);
    match door.answer(&id, within) {
        Ok(Some(o)) if matches!(o.state, OrderState::Acknowledged | OrderState::Done) => Ok(()),
        Ok(Some(o)) if o.state == OrderState::Failed => Err(Unordered::Refused(format!(
            "order not received: {seat}'s work order {} failed after {} attempts: {}",
            id.0,
            o.attempts,
            o.why.unwrap_or_default()
        ))),
        Ok(Some(o)) => Err(Unordered::Refused(format!("{seat}'s work order {} was {:?}", id.0, o.state))),
        Ok(None) => Err(Unordered::Unanswered(format!(
            "{kind} started in {seat} and its work order {} was not acknowledged within {}s: \
             the delivery worker holds it and delivers it when the seat reads idle",
            id.0,
            within.as_secs()
        ))),
        Err(e) => Err(Unordered::Unanswered(format!("{seat}'s work order {} went unheard: {e}", id.0))),
    }
}

/// Say how to reach an agent a spawn could not, where the kind knows a way.
///
/// The failure this softens is measured rather than imagined: `spawn`'s work
/// order failed to arrive seven times in one night, and every one of those
/// agents was started, alive, and recovered by hand over its own session
/// channel. What that recovery cost each time was somebody listing every agent
/// on the machine and working out which name belonged to the pane that had just
/// failed. wsp is the only thing that already knows.
///
/// Best effort by construction, and never wrong about *whose* agent it names —
/// a work order sent to the handle here would go to whoever it names, so
/// `agent_commands::pick` refuses an ambiguous one and always will. What it is no
/// longer allowed to be is **silent**, which is what it was on all three of the
/// failures robustness-041 reproduced; it is asked the spawn rather than the seat
/// for the reason `agent_commands` measures, and it may hedge.
///
/// The order of the two lines at the call sites is load-bearing: the caller
/// prints *why* the spawn failed and then calls this, so the wait inside delays
/// the advice and never the diagnosis.
pub fn unreached(how: &dyn agent_commands::Kind, place: &dyn Place, spawn: &crate::agent_commands::Spawn) {
    if let Some(line) = agent_commands::recovery(how.address(place, spawn)) {
        eprintln!("wsp: {line}");
    }
}

/// Wait for a just-started agent to be ready for input, on the CLI's patience.
///
/// The one thing a second caller of `place.start` needs and cannot have: the
/// two-question sequence — *does it exist*, *will it listen* — is this file's,
/// and [`Patience`] is deliberately private because its numbers were each set
/// by a failure and are not a knob. `wsp resume` starts an agent exactly the
/// way `spawn` does and waits exactly as long.
pub fn ready(
    place: &dyn Place,
    how: &dyn agent_commands::Kind,
    spawn: &crate::agent_commands::Spawn,
    kind: &str,
) -> Result<(), String> {
    wait_ready(place, how, spawn, kind, &Patience::default())
}

/// What `spawn` resolved its argument to.
struct Work {
    task: Option<String>,
    project: Option<String>,
    /// The **worklist** this spawn is being seated on, when `--govern` named
    /// one rather than a project.
    ///
    /// A separate field rather than a scope in `project`, and that is the whole
    /// reason it exists: `project` is what the pane is *standing in* — it fills
    /// `WSP_PROJECT`, it resolves the cwd, and every reading of "where am I"
    /// walks it — and a worklist is none of those things. A slug written into
    /// it would give the custodian a brief about a project that does not exist,
    /// which is precisely the near miss the `--govern` guard below refuses to
    /// make.
    list: Option<String>,
    /// The **primary interface's** seat (`wsp-279`), the one custodial scope
    /// that is neither a project nor a list — so a flag of its own rather than
    /// a name in either field above, for `list`'s reason: each of those is read
    /// as a place, and this seat stands in no project and runs no list.
    primary: bool,
    /// The workspace's opening name. A claim renames it after the task a
    /// moment later — to the same thing, for a task, so the window does not
    /// change its name under whoever was already looking at it. A project
    /// keeps this one.
    label: String,
}

/// A task, or a project, or nothing that resolves.
///
/// **A positional is an answer; `-p` is a claim about where it sits.** It used
/// to be the other way round, and `-p` returned before the id was even looked
/// at — so `wsp spawn <id> -p <project> --agent`, which is what the usage line
/// has printed for as long as `-p` was optional, opened a *project* seat: no
/// claim, no brief, no tree of its own, the trunk as the working directory, and
/// a line saying it had opened `claude`. Nothing in that output was false and
/// the whole of the command had been dropped on the way in (`wsp-143`).
///
/// So the needle is resolved first, always, and `-p` beside it is checked
/// against the answer rather than preferred to it. Agreeing is silence, because
/// it is the redundant spelling of something already true; disagreeing is
/// refused, because that is the near miss that costs — a task claimed in one
/// project's root, briefed about another, and branched in neither.
///
/// A task is tried before a project on the needle alone too, which is the order
/// the ids themselves suggest: `wsp-014` can only be a task, and a project slug
/// can only be a project, so the two collide solely on a title substring —
/// where the task is what was meant, that being the thing you were just reading.
fn resolve(store: &Store, args: &Args, index: &Index) -> Result<Work, String> {
    if let Some(needle) = args.rest.first().cloned() {
        if let Some(w) = resolve_needle(store, args, &needle, index) {
            return w;
        }
    }
    let p = args
        .get("project")
        .ok_or_else(|| "usage: wsp spawn <task|-p project> [--agent]".to_string())?;
    // A worklist, but only for `--govern`. A list is a thing to *run*, not
    // a place to work: it has no root to stand in and no backlog to claim
    // out of, so `-p <slug>` on its own would open a workspace that could
    // not answer the first question asked of it. Under `--govern` it is the
    // obvious thing and needs no flag of its own — the seat's key is a
    // scope, so this is the same command it always was pointed at the other
    // half of one key space.
    if args.has("govern") {
        if let Some(w) = store.worklist(&p) {
            return Ok(Work {
                task: None,
                project: None,
                label: crate::cmd_govern::governor_of(&w.id),
                list: Some(w.id),
                primary: false,
            });
        }
    }
    let proj = index.find(&p).ok_or_else(|| crate::util::flag_read_as_value(&p).unwrap_or_else(|| format!("no project matching `{p}`")))?;
    Ok(Work {
        task: None,
        project: Some(proj.id.clone()),
        label: proj.name.clone(),
        list: None,
        primary: false,
    })
}

/// The primary interface's seat, as `spawn` resolves it: no task, no project,
/// no list, and the label a person reads it by.
fn primary_work() -> Work {
    Work {
        task: None,
        project: None,
        list: None,
        primary: true,
        label: cmd_govern::governor_of(crate::governors::PRIMARY),
    }
}

/// What the positional names, or `None` when it names nothing this verb can
/// spawn on — so that `resolve` can fall through to `-p` rather than refuse.
fn resolve_needle(
    store: &Store,
    args: &Args,
    needle: &str,
    index: &Index,
) -> Option<Result<Work, String>> {
    // The name a rotation and a reseat resolve the primary seat by, since both
    // hand `resolve` the scope they read off the record.
    if args.has("govern") && crate::governors::is_primary(needle) {
        return Some(Ok(primary_work()));
    }
    if args.has("govern") || args.get("check").is_some() {
        if let Some(w) = store.worklist(needle) {
            return Some(Ok(Work {
                task: None,
                project: None,
                label: crate::cmd_govern::governor_of(&w.id),
                list: Some(w.id),
                primary: false,
            }));
        }
    }
    // **Under `--govern` a row is found by its exact id and nothing looser**
    // (`wsp-941`). The needle there is a scope: a rotation and a reseat hand
    // over the project id they read off the record. `find_task` would fall
    // through to a title search, so a project named in one open row's title
    // resolved to that row. The successor then stood in that row's project,
    // and a plain `spawn <project> --govern` was refused as "a task". An exact
    // id is still looked up so that the refusal below can name it.
    let row = match args.has("govern") {
        true => store.task(needle),
        false => store.find_task(needle),
    };
    if let Some(t) = row {
        let project = match agrees(args, index, t.project.as_deref(), needle) {
            Ok(p) => p,
            Err(e) => return Some(Err(e)),
        };
        return Some(Ok(Work {
            project,
            label: cmd_agent::task_label(&t).unwrap_or_else(|| t.title.clone()),
            task: Some(t.id),
            list: None,
            primary: false,
        }));
    }
    index.find(needle).map(|proj| {
        Ok(Work {
            task: None,
            project: Some(proj.id.clone()),
            label: proj.name.clone(),
            list: None,
            primary: false,
        })
    })
}

/// Where the work this needle names actually sits, once `-p` has had its say.
///
/// `None` here means the project was left as it was found: a task carrying no
/// project of its own has nothing for `-p` to disagree with, so a project named
/// beside it is the only thing that has ever located it. Every other case
/// resolves the name to an id first, because the whole point is comparing two
/// projects and aliases make that comparison a string comparison.
fn agrees(
    args: &Args,
    index: &Index,
    project: Option<&str>,
    needle: &str,
) -> Result<Option<String>, String> {
    let Some(p) = args.get("project") else {
        return Ok(project.map(str::to_string));
    };
    let named = index
        .find(&p)
        .ok_or_else(|| crate::util::flag_read_as_value(&p).unwrap_or_else(|| format!("no project matching `{p}`")))?
        .id
        .clone();
    match project {
        // Nothing to contradict.
        None => Ok(Some(named)),
        Some(here) if here == named => Ok(Some(here.to_string())),
        Some(here) => Err(format!(
            "`{needle}` is a task in {here}, not in {p} — drop the -p, or name a task of {p}"
        )),
    }
}

pub fn spawn(store: &Store, args: &Args) -> i32 {
    // No pre-flight question about a socket. `backend::available()` used to guard
    // this and printed a backend sentence for a backend fact; a backend that is not
    // answering now says so from the call that wanted it, which arrives at the
    // same moment and names what it stopped.
    let place = match spawn_backend(args) {
        Ok(place) => place,
        Err(e) => {
            eprintln!("wsp: {e}");
            return 1;
        }
    };
    if args.has("primary") {
        return seat_primary(place.as_ref(), crate::cycle::seats(), store, args);
    }
    place_work(place.as_ref(), store, args)
}

/// [`backend`] for a spawn: compound's host is `WSP_HOST`'s
/// ([`crate::host::chosen`]; the in-process host by default), so under
/// `manager` the seat is `seat.spawn`'s and its first order is heard acked.
/// A manager that does not answer is the error, "host silent", and never the
/// in-process host in its place.
fn spawn_backend(args: &Args) -> Result<Box<dyn Place>, String> {
    match chosen(args) {
        Chosen::Headless => Ok(backend(args)),
        Chosen::Compound => crate::place_compound::Compound::chosen(env!("CARGO_PKG_VERSION"))
            .map(|c| Box::new(c) as Box<dyn Place>)
            .map_err(|e| e.to_string()),
    }
}

/// The project whose root the primary interface stands in, absent `--cwd`.
///
/// **A project's root because nowhere else may be stood in** ([`grounded`]:
/// Claude Code's folder-trust prompt exits an agent anywhere it was never told
/// to trust), and **wsp's because that is the tool the seat works through**: it
/// reads the fleet with wsp's verbs and files wsp's rows more than any other
/// project's (the README's gpui-migration table). It holds no claim and gets
/// no tree, so it stands in the trunk the way a project custodian does, and
/// changes nothing there.
pub const PRIMARY_STANDS_IN: &str = "wsp";

fn primary_root(index: &Index) -> Option<String> {
    index.root_of(PRIMARY_STANDS_IN)
}

/// Where a list's own seat starts: the root of the list's home project, the
/// one its governor answers for (`worklist::home`: stated, then the members'
/// shared one, then the one that made it), and only when that project has no
/// root, the root its members stand in most ([`crate::resolve::list_root`]).
///
/// **Never a member's first** (`wsp-767`). The list's seat is the list's, not
/// a member's: `retro-8` began with `inbox-001`, a project with no root, and
/// its reseat failed with "no directory to start the agent in" there and after
/// that row moved, though the list's own project had a root all along.
fn list_seat_root(store: &Store, index: &Index, list: &str) -> Option<String> {
    store
        .worklist(list)
        .and_then(|w| crate::worklist::home(store, &w))
        .and_then(|h| index.root_of(&h.project))
        .or_else(|| crate::resolve::list_root(store, index, list))
}

/// What to say when [`list_seat_root`] finds nothing: which project lacks a
/// root, rather than the bare "no directory".
fn list_has_no_root(store: &Store, list: &str) -> String {
    match store.worklist(list).and_then(|w| crate::worklist::home(store, &w)) {
        Some(h) => format!("the list {list}'s project {} has no root, and none of its members' projects has one", h.project),
        None => format!("the list {list} has no project (give it one with `wsp worklist edit {list} --project`), and none of its members' projects has a root"),
    }
}

/// `wsp spawn --primary`: fill the primary interface's seat if nobody is in it,
/// and say who is if somebody is (`wsp-279`).
///
/// **On demand, and idempotent, because the caller is a button.** compound's
/// Chat and ⌘J call this when the census shows nobody in the seat, and a
/// second press must not open a second seat — so a held seat is the ordinary
/// answer and exits 0, naming the seat, and seats nothing. Asked of
/// [`crate::repair::reading`], the one reading of "is anybody in this seat" the
/// reconciler and `--reseat` share, so a pane that was killed reads `gone` here
/// and is refilled, where the record alone would still name it.
///
/// **The reseat's claim is the duplicate guard**, taken before anything opens,
/// for [`cmd_govern::claim_seat`]'s reason: the seat is written only once the
/// workspace exists, so two presses a second apart would both read it empty.
/// The claim is overwritten by the seat being taken, and given back by hand
/// when the spawn fails, so a failed press is not a twenty-minute lock-out.
///
/// What it is not: a refill by the daemon (the reconciler leaves this scope
/// alone, see `repair::seat_scopes`), a second seat on another machine (`--on`
/// is refused: the seat is the person's, and the person is at this one), or a
/// claim — it is a custodial spawn, so it is outside the machine's cap the way
/// a governor is.
fn seat_primary(place: &dyn Place, seats: &dyn crate::cycle::Seats, store: &Store, args: &Args) -> i32 {
    let p = Paint::new();
    let scope = crate::governors::PRIMARY;
    if let Some(extra) = args.rest.first() {
        eprintln!("wsp: --primary seats the primary interface, which is no project's - `{extra}` has no place in it");
        return 2;
    }
    for clash in ["govern", "verify", "project", "check", "on"] {
        if args.has(clash) {
            eprintln!("wsp: --primary is its own seat - not with --{clash}");
            return 2;
        }
    }
    // The custodial spawn, on the one scope it does not name a place for — so
    // the tier, the kind, the backend and the directory are the caller's, and
    // the rest is `--govern`'s. Read before anything can answer "held", so a
    // press that seats nothing does not also report its own flags as unread.
    let valued: Vec<(&str, String)> = ["kind", "model", "effort", "cwd"]
        .into_iter()
        .filter_map(|k| args.get(k).map(|v| (k, v)))
        .collect();
    let mut flags: Vec<(&str, &str)> = vec![("govern", "true")];
    flags.extend(valued.iter().map(|(k, v)| (*k, v.as_str())));
    for b in ["headless", "compound", "json", "focus", "full", "subagents"] {
        if args.has(b) {
            flags.push((b, "true"));
        }
    }
    let governors = store.governors();
    let held = |seat: &str| {
        let since = governors.get(scope).and_then(|r| r.get("since")).and_then(Value::as_str).unwrap_or_default();
        match args.json() {
            true => println!("{}", json!({ "seat": seat, "scope": scope, "seated": false, "held": true, "since": since })),
            false => {
                println!("{} {}  {}", p.cyan("▣"), p.bold(scope), p.dim(&format!("held by {seat}")));
                println!("  {}", p.dim("nothing seated · `wsp govern primary --tell -` speaks to it"));
            }
        }
    };
    match crate::repair::reading(store, seats, scope) {
        crate::repair::Occupancy::Occupied => {
            held(&cmd_govern::seat_held(scope, &governors).map(|s| s.pane).unwrap_or_default());
            return 0;
        }
        // The machine that cannot be seen: a second seat opened on a guess is
        // the duplicate this verb exists not to make.
        crate::repair::Occupancy::Unreadable => {
            eprintln!("wsp: no backend answered for the primary seat's pane, so whether anybody is in it cannot be read - nothing seated");
            return 1;
        }
        crate::repair::Occupancy::Vacant(_) => {}
    }
    // Before the claim, which writes to the record (`wsp-1129`).
    if let Err(code) = crate::cmd_role::gate_slot(store, scope, crate::cmd_role::SlotMove::Spawn) {
        return code;
    }
    if !cmd_govern::claim_seat(store, scope) {
        match args.json() {
            true => println!("{}", json!({ "seat": null, "scope": scope, "seated": false, "held": false, "seating": true })),
            false => println!("{} {}  {}", p.cyan("▣"), p.bold(scope), p.dim("already being seated - nothing seated twice")),
        }
        return 0;
    }
    let code = place_work(place, store, &Args::synth("spawn", &[scope], &flags));
    if code != 0 {
        cmd_govern::release_seat_claim(store, scope);
    }
    code
}

/// Which backend places this work: a terminal, a supervisor with none, or a
/// compound session — a terminal wsp itself owns rather than backend's.
///
/// The flag is the whole of the choice and there is deliberately no inference
/// behind it. What `--headless` buys is an agent that can be started, told,
/// observed and stopped with no terminal anywhere; what it costs is the one
/// thing a supervisor cannot give you, which is an agent you can **sit down in
/// front of** — no permission prompts, no input box, no attaching. `--compound`
/// buys that back through a different multiplexer: a real pty, hosted by
/// `compound-sup` rather than backend (`compound-064`). That is a decision about
/// how you mean to work with this agent rather than a detail of where it runs,
/// so it is asked rather than guessed, and the two flags are mutually
/// exclusive for the same reason a seat cannot be in two backends at once.
///
/// Everything below this line is backend-agnostic already, which is the port
/// earning itself: `place_work` was written against `&dyn Place` and needed no
/// change to grow a second implementor, or now a fourth.
///
/// `pub(crate)` because `wsp stamp` asks the same question — which backend is
/// running the agents — and a second copy of this match is a second place to
/// forget when the next implementor lands. That is this repository's oldest
/// lesson about hand-kept lists, and the port is the thing that makes one copy
/// enough.
/// Which backend a spawn asked for, as a value.
///
/// Split out of [`backend`] so the CHOICE can be tested without constructing
/// one: `Place` has no `name()` — `cmd_stamp` pairs `LOCAL_BACKEND_NAMES` with
/// `local_backends()` by position for exactly that reason — so a test that
/// reached for the concrete type would pass just as happily with the arms the
/// wrong way round.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Chosen {
    Headless,
    Compound,
}

pub fn chosen(args: &Args) -> Chosen {
    // `--compound` is still accepted and still means compound; since the flip
    // it names the default rather than departing from it, so every script and
    // work order written during the migration keeps working.
    match args.has("headless") {
        true => Chosen::Headless,
        false => Chosen::Compound,
    }
}

/// The flag that makes `claim` read the same port the caller just opened the
/// seat on, or `None` for the default, which needs none.
///
/// `claim` asks [`backend`] which census to read a seat off, and a claim run
/// by `spawn` is a synthesised command line that carried none of the caller's
/// flags — so `spawn --backend` put the seat on backend and the claim then looked
/// for it on compound, found nothing, and recorded no session and no tree; for
/// `--headless` the supervisor's seat was read off compound the same way. The
/// seat and the claim are two halves of one act, and the second has to ask the
/// party the first used. One copy of the mapping, so the two callers that open
/// a seat and then claim it (`spawn`, `resume`) cannot drift from [`chosen`].
pub fn backend_flag(c: Chosen) -> Option<(&'static str, &'static str)> {
    match c {
        Chosen::Headless => Some(("headless", "true")),
        Chosen::Compound => None,
    }
}

pub fn backend(args: &Args) -> Box<dyn Place> {
    // Through [`chosen`] rather than re-matching the flags, which is the same
    // "one copy" rule this module argues everywhere else and which this
    // function broke for a fortnight: the arms below were a verbatim second
    // copy of `chosen`'s, so the tests that assert the default since
    // `compound-112` were asserting it against a function nothing called.
    // They would have gone on passing had this copy drifted.
    match chosen(args) {
        Chosen::Headless => Box::new(crate::place_super::Supervisor::new()),
        Chosen::Compound => Box::new(crate::place_compound::Compound::new()),
    }
}

/// The same two, with compound willing to deliver to a seat that cannot vouch
/// for itself (`compound-097`).
///
/// One caller — `wsp tell --anyway` — and it is deliberately a second function
/// rather than a parameter on the one above, so that every OTHER reader of the
/// fleet keeps the safe backend by construction and cannot acquire the unsafe
/// one by passing the wrong bool. backend is unchanged: it watches a pty and can
/// answer about now, so it has nothing to insist past.
pub fn insisting_backends() -> [Box<dyn Place>; 1] {
    [Box::new(crate::place_compound::Compound::new().insisting())]
}

/// The backends a tell or a flush of held tells goes through: compound's host
/// is `WSP_HOST`'s, so under `manager` the sentence is `order.deliver`. A host
/// that does not answer is the error, and the caller holds the tell.
pub fn told_backends(insist: bool) -> Result<[Box<dyn Place>; 1], crate::host::HostError> {
    let c = crate::place_compound::Compound::chosen(env!("CARGO_PKG_VERSION"))?;
    Ok([Box::new(match insist {
        true => c.insisting(),
        false => c,
    })])
}

fn place_work(place: &dyn Place, store: &Store, args: &Args) -> i32 {
    let p = Paint::new();
    let index = Index::new(store.projects());
    let work = match resolve(store, args, &index) {
        Ok(w) => w,
        Err(e) => {
            eprintln!("wsp: {e}");
            return 2;
        }
    };

    // A shared row allocated to another user runs on their wsp: refused before
    // anything opens, and before the hub is asked (wsp-416).
    if let Some(t) = work.task.as_deref() {
        if let Some(user) = crate::addon::get().allocated_elsewhere(store, t) {
            eprintln!("wsp: {t} is allocated to {user}; it runs on their wsp");
            return 1;
        }
    }

    let on = match placement(store, args) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("wsp: {e}");
            return 2;
        }
    };

    // Where this work sits, which is the one thing the tier default below reads
    // — and it is read here, off the store this function already holds, so that
    // `tier` itself stays a function four literals can check. `Running::read`
    // is the same directory read `wsp message` and `wsp task` do to answer the
    // same question, and it is paid on every spawn rather than behind the
    // trigger, because the trigger is one expression inside `tier` and copying
    // it out here to save a directory listing would be two places to change it.
    let governors = store.governors();
    let running = crate::worklist::Running::read(store);
    // `list_for` and not `list_of`: a barrier or verifier row is spawned by a
    // list without being a member (`wsp-165`), and the seat it starts under
    // is the list's.
    let row_list = work
        .task
        .as_deref()
        .and_then(|t| store.find_task(t))
        .and_then(|t| running.list_for(&t).map(str::to_string));
    let scope = Scope {
        governors: &governors,
        index: &index,
        // A `--govern` spawn names its own list; a task spawn is a member of
        // whatever is running over it. Either way this is the front of the
        // walk — see `crate::governors::seat_for`.
        list: work.list.as_deref().or(row_list.as_deref()),
        project: work.project.as_deref(),
    };

    // Both read before anything is opened, so a mistyped alias costs a line of
    // output instead of a workspace to tear down again — and so a tier this
    // infers is printed before the workspace it applies to exists.
    //
    // A leg (`docs/legs.md`) runs at its own entry's tier, which is Sonnet when
    // the entry names none, so the kind and the tier come off the record and not
    // off the flags: the member's and the group's `agent` lines do not reach it.
    let leg_name = args.get("leg");
    let leg_rec = match (&leg_name, work.task.as_deref()) {
        (None, _) => None,
        (Some(name), task) => {
            let clean = !args.has("govern") && !args.has("verify") && args.get("check").is_none() && args.has("agent");
            let found = task
                .filter(|_| clean)
                .and_then(|t| store.find_task(t))
                .and_then(|t| crate::legs::legs(&t).into_iter().find(|l| &l.name == name));
            match (clean, found) {
                (true, Some(l)) => Some(l),
                (true, None) if task.is_some() => {
                    eprintln!("wsp: {} has no leg called {name} — `wsp leg show {}` lists them", task.unwrap_or_default(), task.unwrap_or_default());
                    return 2;
                }
                _ => {
                    eprintln!("wsp: --leg starts one leg of a row: `wsp spawn <row> --agent --leg <name>`, never with --govern, --verify or --check");
                    return 2;
                }
            }
        }
    };
    // A piece (`docs/pieces.md`) is a seat the same way, at its own entry's tier.
    let piece_rec = match args.get("piece") {
        None => None,
        Some(v) => {
            let clean = !args.has("govern")
                && !args.has("verify")
                && args.get("check").is_none()
                && args.has("agent")
                && leg_name.is_none();
            let n = v.parse::<usize>().ok().filter(|n| *n > 0);
            let found = n
                .zip(work.task.as_deref().filter(|_| clean))
                .and_then(|(n, t)| store.find_task(t).and_then(|t| crate::pieces::record(&t).pieces.into_iter().find(|p| p.n == n)));
            match (clean, n, found) {
                (true, Some(_), Some(p)) => Some(p),
                (true, Some(n), None) if work.task.is_some() => {
                    let row = work.task.as_deref().unwrap_or_default();
                    eprintln!("wsp: {row} has no piece {n} — `wsp piece show {row}` lists them");
                    return 2;
                }
                _ => {
                    eprintln!("wsp: --piece starts one piece of a row: `wsp spawn <row> --agent --piece <n>`, never with --govern, --verify, --check or --leg");
                    return 2;
                }
            }
        }
    };
    let entry_tier = leg_rec.as_ref().map(leg_seat::tier_of).or_else(|| piece_rec.as_ref().map(crate::piece_seat::tier_of));
    let kind = match &entry_tier {
        Some(t) => t.0.clone(),
        None => args.get("kind").unwrap_or_else(|| DEFAULT_KIND.to_string()),
    };
    // A kind file that did not parse is an error, not a fall to `Plain`: the
    // spawn would start a program wsp was told to start differently.
    if let Some(why) = agent_commands::refusal_of(&kind) {
        eprintln!("wsp: kind `{kind}` is refused: {why}");
        return 2;
    }
    let tier_args;
    let tier_from = match &entry_tier {
        Some((_, m, e)) => {
            let mut flags: Vec<(&str, &str)> = Vec::new();
            if let Some(m) = &m {
                flags.push(("model", m));
            }
            if let Some(e) = &e {
                flags.push(("effort", e));
            }
            tier_args = Args::synth("spawn", &[], &flags);
            &tier_args
        }
        None => args,
    };
    let (model, effort) = match tier(tier_from, &kind, args.has("agent") || args.has("govern"), &scope) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("wsp: {e}");
            return 2;
        }
    };
    if args.has("agent") {
        if let Err(e) = attention_gate(store, args, &kind, work.task.as_deref()) {
            eprintln!("wsp: {e}");
            return 2;
        }
    }

    // A verifier (`wsp-188`): an agent on a member that holds no claim and
    // has no row, recorded on the member's open pass instead. Never with
    // `--govern` — a verifier spawn must not come near governors.json, and the
    // two together would be an agent told it is the custodian of the work it
    // is checking.
    let verifying = args.has("verify");
    if verifying && (args.has("govern") || work.task.is_none() || !args.has("agent")) {
        eprintln!("wsp: --verify starts a verifier on a member: `wsp spawn <member> --agent --verify`, never with --govern");
        return 2;
    }
    let work = match verifying {
        true => Work { label: crate::verification::seat_label(work.task.as_deref().unwrap_or_default()), ..work },
        false => work,
    };

    let work = match &leg_name {
        Some(l) => Work { label: format!("{} · {l}", work.task.as_deref().unwrap_or_default()), ..work },
        None => work,
    };
    let work = match &piece_rec {
        Some(p) => Work { label: format!("{} · piece {}", work.task.as_deref().unwrap_or_default(), p.n), ..work },
        None => work,
    };

    // A barrier check (`wsp-230`): an agent on a list's group that holds no
    // claim and has no row, recorded on the group's open check instead. On a
    // list, with an agent, and never with `--govern` or `--verify` — a check
    // is told it reads a group, and either of those would tell it otherwise.
    let checking: Option<(String, usize)> = match args.get("check") {
        None => None,
        Some(n) => match (n.parse::<usize>().ok().filter(|n| *n > 0), work.list.clone()) {
            (Some(at), Some(list)) if args.has("agent") && !args.has("govern") && !verifying => Some((list, at)),
            _ => {
                eprintln!("wsp: --check starts a barrier check on a list's group: `wsp spawn <list> --agent --check <N>`, never with --govern or --verify");
                return 2;
            }
        },
    };
    let work = match &checking {
        Some((list, at)) => Work { label: crate::barrier::seat_label(list, *at), ..work },
        None => work,
    };

    // A slot is on a project, so `--govern` on a task is a sentence with no
    // meaning rather than a near miss — and the near miss it would otherwise
    // become is the expensive one: an agent claimed onto a task and told it is
    // the custodian of everything above it.
    if args.has("govern") && work.task.is_some() {
        eprintln!("wsp: --govern seats an agent on a project or a worklist — name one, or use -p");
        return 2;
    }

    // The scope the slot is keyed on, which is a project id or a worklist slug
    // — see [`crate::governors::seat_for`]. Everything below reads it as a name to
    // record a seat under and to tell an agent what it is custodian of, and
    // neither of those cares which of the two it is.
    let governing: Option<String> = match args.has("govern") {
        true => work
            .list
            .clone()
            .or_else(|| work.project.clone())
            .or_else(|| work.primary.then(|| crate::governors::PRIMARY.to_string())),
        false => None,
    };
    // A slot a verb is allowed to takes a new occupant from few (`wsp-1129`).
    // Asked here, before anything is opened or written.
    if let Some(scope) = &governing {
        if let Err(code) = crate::cmd_role::gate_slot(store, scope, crate::cmd_role::SlotMove::Spawn) {
            return code;
        }
    }

    // The seat's cap (`wsp-231`) holds the run and not a hand: a person or a
    // governor asking for an agent explicitly is not a run, so this is said
    // and the agent starts anyway. What the run starts carries its list in
    // the environment, or is a verifier or a check; a governor is not counted
    // at all; and an agent on another machine is that machine's to count.
    let by_hand = std::env::var_os(crate::cycle::OWNED_LIST).is_none()
        && std::env::var_os(crate::cycle::RUN_STEP).is_none()
        && !verifying
        && checking.is_none();
    if by_hand && args.has("agent") && !args.has("govern") && args.get("on").is_none() {
        if let Some((cap, now)) = crate::room::full(store, crate::cycle::seats()) {
            eprintln!(
                "wsp: the seat is at its cap of {cap} ({}) — starting this anyway: a hand spawn is not the run",
                crate::room::names(&now)
            );
        }
    }

    // Still this machine's paths, deliberately. A project root is a path in the
    // store and `~` expands here, which is right while the machines mirror each
    // other and is exactly what the Linux box breaks; host-qualified roots are
    // wsp-025 and are not smuggled in here.
    //
    // `root_for` rather than `root_of`: a project with one root answers the
    // same either way, but `compound`'s two roots mean `root_of`'s silent
    // first-root default is exactly wsp-112's bug — every row in that project
    // landing in `~/claude/compound` whatever its code is. The root is the first
    // one that holds the files the row's overview and packet name; never one
    // its `refs` name (wsp-451), which are files it reads outside its own
    // repository: `compounding-125` and `-128` each carried `refs:
    // ~/claude/compound` and were given trees there, where their work was not.
    // Failing a file, a directory of a root that its words name decides, and so
    // does a decision that it stays (wsp-1089).
    let task_row = work.task.as_deref().and_then(|t| store.task(t));
    let project_root = work.project.as_deref().and_then(|p| index.root_for_row(p, task_row.as_ref()));
    if project_root.is_none() && args.get("cwd").is_none() && work.project.as_deref().is_some_and(|p| index.roots_of(p).is_some_and(|r| !r.is_empty())) {
        eprintln!("wsp: not starting it: {}", crate::resolve::NO_ROOT_HOLDS);
        return 1;
    }
    // A row whose files are another project's is in the wrong project: no seat
    // is started in a tree that cannot hold its work (compounding-613).
    if let (Some(p), Some(row), None) = (work.project.as_deref(), task_row.as_ref(), args.get("cwd")) {
        if let Some(other) = index.row_elsewhere(p, row) {
            eprintln!("wsp: not starting it: {}", crate::resolve::wrong_project(p, &other));
            return 1;
        }
    }
    let cwd = args
        .get("cwd")
        .or(project_root)
        .or_else(|| work.list.as_deref().and_then(|l| list_seat_root(store, &index, l)))
        .or_else(|| work.primary.then(|| primary_root(&index)).flatten());

    // One tree per agent, which is the whole of robustness-010 and is done here
    // rather than asked of the agent. Every softer version of it has been tried
    // in this repository and recorded on that task — naming paths, staging by
    // hunk, announcing first — and each failed the same way: an agent that has
    // to remember a rule is an agent that will be halfway through something
    // more interesting when it matters. An agent that is simply standing in a
    // checkout of its own cannot take anybody's work, because the work is not
    // there to take.
    //
    // Only a task gets one. A project seat is a place to work rather than a
    // piece of work, it has nothing to branch for and nothing to land, and it
    // is where a person reviewing the whole tree wants to be standing.
    // `--no-tree` for the case where you deliberately want the trunk, and a
    // spoken fallback when the tree cannot be made, because a spawn that fails
    // outright over this is worse than a spawn that says where it put you.
    //
    // Asked here rather than inside the arm: a flag nothing read and the help
    // does not list is refused now (`main::unknown_flags`), and a project seat
    // never reaches this arm, so asking down one branch only would refuse the
    // word on the other.
    // The claim's own status refusals (done, blocked), asked before anything is
    // opened: the claim runs after `place.open`, so a refused one left a pane
    // behind (wsp-853). A leg, a piece, a verifier and a check claim nothing.
    if let Some(t) = work.task.as_deref().filter(|_| {
        !verifying && leg_name.is_none() && piece_rec.is_none() && checking.is_none() && !args.has("force") && !args.has("govern")
    }) {
        if let Some(why) = store.find_task(t).and_then(|row| crate::cmd_agent::status_refusal(&row)) {
            eprintln!("wsp: not starting it: {t} is {why}; nothing was opened (`wsp claim {t} --force` takes it anyway)");
            return 1;
        }
    }
    let no_tree = args.has("no-tree");
    // Work that builds waits while the disk is nearly full (`wsp-373`): a
    // build that fails halfway costs more than the wait. A governor, a bare
    // terminal and the primary seat build nothing.
    if (work.task.is_some() || checking.is_some()) && args.has("agent") && !args.has("govern") {
        if let Some(why) = cwd.as_deref().and_then(|c| crate::disk::hold(store, &util::expand(c))) {
            eprintln!("wsp: not starting it: {why}");
            return 1;
        }
    }
    // A check has no task, and reads the trunk: a tree of its own, named for
    // the check, so its builds are nobody else's and `despawn` can take it away.
    let tree_name = work.task.clone().or_else(|| checking.as_ref().map(|(l, at)| crate::barrier::subject(l, *at)));
    let cwd = match (&tree_name, &cwd) {
        (Some(task), Some(root)) if !no_tree => {
            Some(crate::cmd_checkout::tree_for(store, root, task).unwrap_or_else(|| {
                eprintln!("wsp: no tree of its own for {task} — opening in {root}");
                root.clone()
            }))
        }
        _ => cwd,
    };
    // A leg with siblings stands in a tree of its own, cut from the row's tip once
    // what it waits on is merged there (`leg_tree`, wsp-297). Before the order is
    // composed, because the tree is where the seat opens.
    let mut prepared = crate::leg_tree::Prepared::default();
    let cwd = match (&leg_rec, work.task.as_deref(), cwd.as_deref(), &leg_name) {
        (Some(_), Some(task), Some(row_cwd), Some(name)) if !no_tree => {
            let root = work.project.as_deref().and_then(|p| index.root_for_row(p, task_row.as_ref())).unwrap_or_else(|| row_cwd.to_string());
            match crate::leg_tree::prepare(store, &root, row_cwd, task, name) {
                Ok(p) => {
                    let here = p.cwd.clone().or(cwd.clone());
                    prepared = p;
                    here
                }
                Err(why) => {
                    eprintln!("wsp: {why}");
                    return 1;
                }
            }
        }
        _ => cwd,
    };
    // A piece of a wider batch stands in a tree of its own, cut from the row's tip
    // (`piece_seat`, wsp-504); a batch of one stands in the row's.
    let mut piece_prepared = crate::piece_seat::Prepared::default();
    let cwd = match (&piece_rec, work.task.as_deref(), cwd.as_deref()) {
        (Some(pc), Some(task), Some(row_cwd)) if !no_tree => {
            let root = work.project.as_deref().and_then(|p| index.root_for_row(p, task_row.as_ref())).unwrap_or_else(|| row_cwd.to_string());
            match crate::piece_seat::prepare(store, &root, row_cwd, task, pc.n) {
                Ok(p) => {
                    let here = p.cwd.clone().or(cwd.clone());
                    piece_prepared = p;
                    here
                }
                Err(why) => {
                    eprintln!("wsp: {why}");
                    return 1;
                }
            }
        }
        _ => cwd,
    };
    // A bare terminal may stand anywhere; an agent may not, see [`grounded`].
    if args.has("agent") || args.has("govern") {
        if let Err(e) = grounded(&index, cwd.as_deref()) {
            eprintln!("wsp: {e}");
            return 2;
        }
    }

    // Focus is asked for, never assumed. This line used to read
    // `!args.has("no-focus")`, so every spawn dragged the screen onto the new
    // seat unless the caller thought to say otherwise — and `spawn` is run by
    // the queue at least as often as by hand, which meant a batch starting
    // overnight took the screen off whatever a person was reading. backend's
    // `workspace.create` defaults `focus` to false and wsp was opting in; the
    // doc on [`Order::show`] already said `false` by default, so the port
    // stated the rule and this line contradicted it.
    //
    // `--no-focus` is still parsed (`main::BOOL_FLAGS`) and now asks for what
    // already happens: dropping it outright would make an old invocation swallow
    // the id after it rather than fail, which is a worse way to learn.
    //
    // The ask below is honoured and the screen still moves, which is not this
    // line's doing: backend's `workspace.created` runs wsp's own plugin hook, the
    // hook installs the panel, and the `pane.swap` it needs focuses with no way
    // to decline. See `panel::install::install_one` and `fork-002`.
    // Only where an agent is actually going to be started. `--kind` on a bare
    // workspace names nothing that will run, and configuring a runtime nobody
    // is launching would be a variable in a shell somebody else is using.
    // `--govern` reads the same way it does where the slot is taken below: a
    // custodial spawn starts an agent too, and it is the one case where there
    // is no `--agent` flag to look at.
    let will_start = args.has("agent")
        || (args.has("govern") && (work.list.is_some() || work.project.is_some() || work.primary));
    // A row with a packet starts short (`wsp packet`), unless it opted out, the
    // caller asked for `--full`, or the seat is not a plain member's: a leg,
    // a verifier and a check each carry their own order.
    // A small row with none gets one written first (`packet_gen`), so the
    // packet is the default; `packet_bytes` is what the agent will be handed.
    // A leg starts short when its order names a packet of its own (`packet:
    // FILE`, read from the tree the leg stands in): the row's overview and the
    // ordinary preamble are what a 2k-character change otherwise re-reads on
    // every turn (`wsp-357`).
    let leg_last = match (&leg_rec, work.task.as_deref().and_then(|t| store.find_task(t))) {
        (Some(l), Some(t)) => crate::legs::lasts(&crate::legs::legs(&t)).first() == Some(&l.name),
        _ => false,
    };
    let packet_bytes = if !args.has("agent") {
        None
    } else if let (Some(l), Some(task)) = (&leg_rec, work.task.as_deref()) {
        let root = cwd.as_deref().map(util::expand).unwrap_or_default();
        // A leg with no packet of its own is given one, as a member row is.
        crate::packet::give_leg(
            store,
            task,
            &l.name,
            &root,
            args.has("full"),
            args.has("no-packet"),
            agent_commands::of(&kind).short_start(),
        );
        let order = store
            .find_task(task)
            .and_then(|t| crate::legs::legs(&t).into_iter().find(|x| x.name == l.name))
            .map_or_else(|| l.order.clone(), |x| x.order);
        crate::packet::at_leg_spawn(
            task,
            &l.name,
            &order,
            &root,
            leg_last,
            args.has("full"),
            args.has("no-packet"),
            agent_commands::of(&kind).short_start(),
        )
    } else if args.has("agent") {
        crate::packet::at_spawn(
            store,
            work.task.as_deref(),
            !verifying && leg_name.is_none() && piece_rec.is_none() && checking.is_none(),
            args.has("full"),
            args.has("no-packet"),
            agent_commands::of(&kind).short_start(),
        )
    } else {
        None
    };
    let packet_start = packet_bytes.is_some();
    // What this seat is about, in one word: the task, or — under `--govern` —
    // the scope it answers for. Worked out here rather than where the agent is
    // named below, because the seat's environment is fixed when the seat opens
    // and the brief's path is part of it.
    let subject = work
        .task
        .clone()
        .map(|t| match (&leg_name, &piece_rec, verifying) {
            (Some(l), _, _) => format!("{t}-{l}"),
            (None, Some(p), _) => format!("{t}-{}", p.n),
            (None, None, true) => format!("{t}-verify"),
            (None, None, false) => t,
        })
        .or_else(|| checking.as_ref().map(|(l, at)| crate::barrier::subject(l, *at)))
        .or_else(|| work.list.clone())
        .or_else(|| work.project.clone())
        .or_else(|| work.primary.then(|| crate::governors::PRIMARY.to_string()))
        .unwrap_or_default();
    // Where this seat's brief will be written, when the kind is one that reads
    // a brief out of a file. Named now and written later: the environment has
    // to be settled before `open`, and the brief cannot be composed until the
    // claim has landed a moment after it. The path is knowable in advance,
    // which is the whole reason this works.
    let brief_at = (will_start && !subject.is_empty() && agent_commands::of(&kind).brief_file())
        .then(|| brief_path(store, &subject));
    // What this seat may reach outside its tree, settled here for the same
    // reason the brief's path is: the environment is fixed when the seat opens,
    // and by then the tree and the task are both known.
    let outside = reach(store, work.task.as_deref(), work.project.as_deref(), cwd.as_deref());
    let occupant =
        will_start.then(|| Occupant { kind: &kind, brief: brief_at.as_deref(), reach: &outside, packet: packet_start });
    // `--govern` is the custodial spelling and the only one: it refuses a task
    // outright, so the flag alone says everything `seat_env`'s `custodian` half
    // needs. Asked here rather than read again below, because the environment
    // is fixed by `open`, which this feeds.
    let custodian = args.has("govern");
    let mut order = order(&work, cwd.as_deref(), on.as_deref(), args.has("focus"), occupant, custodian);
    // A leg's baton has a place wsp knows (`wsp-372`): `wsp leg done` reads it
    // when `--from` is not given, and the orders say to write it there.
    if let (Some(name), Some(task)) = (&leg_name, work.task.as_deref()) {
        order.env.insert("WSP_BATON".into(), crate::closing::baton_path(store, task, name).display().to_string());
        // The same file is the leg's exit (`wsp-617`): `wsp submit` reads it from
        // `$WSP_EXIT` and, told it is a leg's, closes the leg with it as baton.
        order.env.insert("WSP_EXIT".into(), crate::closing::baton_path(store, task, name).display().to_string());
        order.env.insert(crate::throttle::SEAT_KIND.into(), crate::exit::Kind::Leg.word().into());
    }
    // A row's scratch has an owner (`wsp-373`): build dirs and copies outside
    // its tree go here, and wsp removes them when the row closes.
    if will_start {
        if let Some(task) = work.task.as_deref() {
            let scratch = crate::scratch::path(store, task);
            let _ = std::fs::create_dir_all(&scratch);
            order.env.insert("WSP_SCRATCH".into(), scratch.display().to_string());
        }
    }
    // And so is the verdict of a member, a verifier and a check (`wsp-374`): the
    // closing verb reads it when it is given no `--from`, and a file left by an
    // earlier run of the same row is taken away as the new one starts.
    if will_start && leg_name.is_none() && piece_rec.is_none() {
        let verdict = match (&checking, work.task.as_deref()) {
            (Some((list, at)), _) => Some((crate::barrier::subject(list, *at), crate::closing::Kind::Check)),
            (None, Some(task)) if verifying => Some((task.to_string(), crate::closing::Kind::Verifier)),
            (None, Some(task)) if args.has("agent") && !args.has("govern") => Some((task.to_string(), crate::closing::Kind::Member)),
            _ => None,
        };
        if let Some((key, kind)) = verdict {
            crate::closing::clear_verdict(store, &key, kind);
            order.env.insert("WSP_VERDICT".into(), crate::closing::verdict_path(store, &key, kind).display().to_string());
            // The same place, by the name `wsp submit` reads (docs/exit-packet.md §2).
            order.env.insert("WSP_EXIT".into(), crate::closing::verdict_path(store, &key, kind).display().to_string());
            order.env.insert(crate::throttle::SEAT_KIND.into(), kind.seat_word().into());
        }
    }
    // `--on`: the row's tree goes up first and nothing starts on a half copy
    // (`docs/remote-agents.md` section 6). The seat's record then holds the FAR
    // path as its directory; the claim keeps the seat's own tree.
    if let Some(machine) = on.as_deref() {
        let copied = match (work.task.as_deref(), cwd.as_deref()) {
            (Some(task), Some(tree)) => copy_up(store, machine, task, tree),
            _ => Err(format!("--on {machine} needs a task: the copy to {machine} is one row's tree")),
        };
        match copied {
            Ok(far) => order.cwd = Some(far),
            Err(why) => {
                eprintln!("wsp: not starting it: {why}");
                return 1;
            }
        }
    }
    // Whether the open of a leg or a piece below moves the row from `todo`: a
    // start that does not happen after all puts it back.
    let was_todo = work.task.as_deref().and_then(|t| store.find_task(t)).is_some_and(|t| t.status() == crate::model::Status::Todo);
    // The leg is written `running` under the store lock before its seat exists,
    // so it is the key a retried spawn finds, and taken back if no seat comes.
    if let (Some(name), Some(task)) = (&leg_name, work.task.as_deref()) {
        if let Err(why) = leg_seat::open(store, task, name) {
            eprintln!("wsp: {why}");
            return 1;
        }
        // A leg's seat claims nothing, but a shared row is the hub's to lease
        // all the same (wsp-896), so another user's spoke is refused it and it
        // reads held while any leg runs. Taken once the leg is open and the row
        // `doing`: taken on a `todo` row, the sync worker could give it back as
        // finished (`hub_lease::finished`) before the open. Each leg's start
        // takes it again, which the hub answers its own holder as a renewal; it
        // goes back once the row leaves `doing`. Refused, the open is undone and
        // the row left as it was.
        if let Err(why) = crate::addon::get().before_claim(store, task) {
            leg_seat::unopen(store, task, name);
            if was_todo {
                put_back_todo(store, task, "leg", REFUSED);
            }
            eprintln!("wsp: not starting leg {name} of {task}: {why}");
            return 1;
        }
        crate::leg_tree::record(store, task, name, &prepared);
    }
    // And a piece, the same: `running` under the store lock before the seat exists
    // (refused for a later batch, naming what is open), taken back if none comes.
    // It claims nothing either, so the row's hub lease is taken as a leg's is
    // (wsp-911).
    if let (Some(pc), Some(task)) = (&piece_rec, work.task.as_deref()) {
        if let Err(why) = crate::piece_seat::open(store, task, pc.n) {
            eprintln!("wsp: {why}");
            return 1;
        }
        if let Err(why) = crate::addon::get().before_claim(store, task) {
            crate::piece_seat::unopen(store, task, pc.n);
            if was_todo {
                put_back_todo(store, task, "piece", REFUSED);
            }
            eprintln!("wsp: not starting piece {} of {task}: {why}", pc.n);
            return 1;
        }
        crate::piece_seat::record_tree(store, task, pc.n, &piece_prepared);
    }
    let opened_at = util::now_iso();
    // A custodian is not opened on a pane that has verified (`wsp-1195`).
    let opened = match &governing {
        Some(scope) => open_unbarred(place, store, scope, &order),
        None => place.open(&order),
    };
    let seat = match opened {
        Ok(v) => v,
        Err(e) => {
            if let (Some(name), Some(task)) = (&leg_name, work.task.as_deref()) {
                leg_seat::unopen(store, task, name);
            }
            if let (Some(pc), Some(task)) = (&piece_rec, work.task.as_deref()) {
                crate::piece_seat::unopen(store, task, pc.n);
            }
            // The lease the leg's or piece's start took above goes back with the
            // start (wsp-1126): the row put back to `todo` as a refused lease
            // leaves it, which is over as far as the lease goes, and the add-on
            // gives it back now rather than at its expiry. A row that was
            // `doing` already keeps the lease its earlier parts run under.
            let part = match (&leg_name, &piece_rec) {
                (Some(_), _) => Some("leg"),
                (None, Some(_)) => Some("piece"),
                (None, None) => None,
            };
            if let (Some(part), Some(task)) = (part, work.task.as_deref()) {
                if was_todo {
                    put_back_todo(store, task, part, "its seat did not open");
                }
                crate::addon::get().row_moved(store, task);
            }
            eprintln!("wsp: {e}");
            return 1;
        }
    };
    // Before the claim, which may write this seat onto a leg or a piece.
    crate::cycle::retire_endings(store, seat.as_str());

    // The claim, through the one implementation of it. It refuses on work that
    // is done, work that is blocked, and work a live agent is holding, and each
    // refusal is a reason not to start an agent here — a spawn onto a blocked
    // task is precisely what that guard exists to prevent. The workspace is
    // left standing either way: it is a terminal in the right tree, which is
    // what you would have opened by hand, and closing something that already
    // has a shell in it to tidy up after a refusal is a worse trade.
    // The spawn's key, read before the claim below writes this seat's start
    // into the log (`spawn_key`). A verifier is not one of the row's attempts:
    // keyed by the row it would share the key of the member seat after it, so
    // the host mints it one of its own.
    let key = match verifying {
        true => None,
        false => spawn_key(store, work.task.as_deref()),
    };
    // From before the claim binds the seat to the row until its first order is
    // recorded, no send-back is typed to it: the idle retry (`wsp-1043`) and a
    // reason just written (`wsp-1044`) leave the seat to that order. A verifier
    // binds nothing, so it holds nothing back.
    let starting = work.task.as_deref().filter(|_| !verifying).and_then(|t| crate::repair::hold_for_first_order(store, t));
    let claimed = match &work.task {
        // No claim: the member's own claim is its agent's, and a verifier is
        // somebody else. The pass is the record, and it gets the seat now —
        // before the agent starts, because the brief it reads at start-up
        // finds it by this seat.
        Some(t) if verifying => crate::verification::name_seat(store, t, seat.as_str()),
        // A leg claims nothing either: its entry gets the seat, the pane is bound
        // to the row, and the log gets the start line a claim would have written.
        Some(t) if leg_name.is_some() => {
            let room = place.room(&seat);
            let stand = leg_seat::Standing { room: room.as_deref(), cwd: cwd.as_deref(), kind: &kind };
            leg_seat::attach(store, t, leg_name.as_deref().unwrap_or_default(), seat.as_str(), &stand)
        }
        // A piece claims nothing: its entry gets the seat, the pane is bound to the
        // row with `"piece": n`, and the log gets the start line.
        Some(t) if piece_rec.is_some() => {
            let room = place.room(&seat);
            let spawned = crate::cmd_agent::spawned_at(
                piece_rec.as_ref().and_then(|p| p.policy.model.as_deref()),
                piece_rec.as_ref().and_then(|p| p.policy.effort.as_deref()),
            );
            let stand = crate::piece_seat::Standing { room: room.as_deref(), cwd: cwd.as_deref(), kind: &kind, spawned: &spawned };
            crate::piece_seat::attach(store, t, piece_rec.as_ref().map_or(0, |p| p.n), seat.as_str(), &stand)
        }
        Some(t) => {
            // **A member is started once** (`wsp-603`): one spawn opens one seat.
            // If the row already has a bound, claimed seat that is standing, this
            // one is the second, and it is ended at once and logged — two agents
            // wrote into one tree for sixteen minutes before anyone saw it.
            // `--force` is a person taking the row off whoever has it.
            if !args.has("force") {
                if let Some(twin) = standing_twin(store, t, seat.as_str(), &|h| seat_stands(place, h)) {
                    let _ = place.stop(&seat);
                    if let Some(mut row) = store.task(t) {
                        let _ = crate::log::note(
                            store,
                            &mut row,
                            &format!("a second start came up as {seat} while {twin} held the claim; ended {seat} at once"),
                        );
                    }
                    eprintln!("wsp: {t} is already started in {twin}, so the second seat {seat} was ended and nothing was started in it");
                    return 1;
                }
            }
            // The seat, under the name the claim still calls it. `claim --pane`
            // is `cmd_agent`'s vocabulary and migrating it is its own task; the
            // string is the same string either way.
            let mut flags: Vec<(&str, &str)> = vec![("pane", seat.as_str())];
            // Where the seat was put, said by the one party that knows. The
            // claim asks backend otherwise, and a seat backend does not draw came
            // back as no room and the tree the caller stood in — on a worklist
            // spawn, the previous member's (`wsp-142`).
            let room = place.room(&seat);
            if let Some(r) = &room {
                flags.push(("workspace", r));
            }
            if let Some(c) = &cwd {
                flags.push(("cwd", c));
            }
            if will_start {
                flags.push(("kind", &kind));
            }
            // The tier travels with the claim, because the claim is what
            // writes the attempt down. `spawn` is the only caller that knows
            // it — an agent claiming at its own shell has no flag to pass and
            // leaves the clause off, which is the honest record of a claim
            // made with nothing stated.
            if let Some(m) = &model {
                flags.push(("model", m));
            }
            if let Some(e) = &effort {
                flags.push(("effort", e));
            }
            let packet_flag = packet_bytes.map(|b| b.to_string());
            if let Some(bytes) = &packet_flag {
                flags.push(("packet", bytes));
            }
            if args.has("force") {
                flags.push(("force", "true"));
            }
            if args.json() {
                flags.push(("json", "true"));
            }
            flags.extend(backend_flag(chosen(args)));
            cmd_agent_claim(store, t, &flags) == 0
        }
        // The check's seat goes on its open entry, for the verifier's reason.
        None => match &checking {
            Some((list, at)) => crate::barrier::name_seat(store, list, *at, seat.as_str()),
            None => false,
        },
    };
    if let (Some((list, at)), false) = (&checking, claimed) {
        orphan_check_seat(place, store, list, *at, &seat, &opened_at);
        eprintln!(
            "wsp: opened {seat} — but no check is open on group {at} of {list}, so no agent was started and {seat} was ended; \
             `wsp worklist advance {list}` opens one when it is owed"
        );
        return 1;
    }
    if work.task.is_some() && !claimed {
        if let (Some(name), Some(task)) = (&leg_name, work.task.as_deref()) {
            // Another start of this leg seated it first (`wsp-1191`): this
            // terminal is the second, and is closed.
            let twin = store
                .find_task(task)
                .and_then(|t| crate::legs::legs(&t).into_iter().find(|l| &l.name == name))
                .and_then(|l| l.pane)
                .filter(|held| held != seat.as_str());
            if let Some(twin) = twin {
                let _ = place.stop(&seat);
                eprintln!(
                    "wsp: leg {name} of {task} {} {twin}, so {seat} was ended and nothing was started in it",
                    crate::legs::SEATED_ALREADY
                );
                return 1;
            }
            leg_seat::unopen(store, task, name);
            eprintln!("wsp: opened {seat} — but leg {name} of {task} could not be seated, so no agent was started");
            return 1;
        }
        if let (Some(pc), Some(task)) = (&piece_rec, work.task.as_deref()) {
            crate::piece_seat::unopen(store, task, pc.n);
            eprintln!("wsp: opened {seat} — but piece {} of {task} could not be seated, so no agent was started", pc.n);
            return 1;
        }
        match verifying {
            true => eprintln!(
                "wsp: opened {seat} — but no pass is open on {} to verify, so no agent was started; \
                 `wsp worklist advance` opens one when it is owed",
                work.task.as_deref().unwrap_or_default()
            ),
            false => eprintln!("wsp: opened {seat} — but the claim was refused, so no agent was started"),
        }
        return 1;
    }

    // The other assignment: this workspace is the custodian of a project. Done
    // here, beside the claim and for the same reason it is here rather than
    // after the agent starts — the agent's `SessionStart` hook runs `wsp
    // brief`, and a slot recorded a second later is a custodian whose first
    // sight of itself is a brief about holding nothing.
    if let Some(project) = &governing {
        // What this spawn was given goes on the seat it took (`wsp-117`, closed
        // by `wsp-177`). `take` keeps the old tier only for a pane re-taking its
        // own seat. So a seat Ed filled with `--model opus --effort high` was
        // recorded with neither, and every rotation and reseat after it read
        // the record and started the successor at the settings file's tier.
        let record_tier = || cmd_govern::note_started(store, project, &kind, model.as_deref(), effort.as_deref());
        match place.room(&seat) {
            Some(ws) => match cmd_govern::take(store, project, &ws, seat.as_str()) {
                Ok(Some((_, room))) => {
                    record_tier();
                    println!("  {}", p.dim(&format!("{project} seat taken from {room}")))
                }
                Ok(None) => {
                    record_tier();
                }
                // Before any agent is started, so nothing is told it is a
                // custodian of a seat it does not hold. The workspace stays, as
                // it does for a refused claim above.
                Err(v) => {
                    eprintln!("{}", v.refusal(project));
                    eprintln!("wsp: opened {seat}, but no agent was started");
                    return 1;
                }
            },
            // The workspace id is backend's word and the port has none for it, so
            // this is the one fact `spawn` cannot get through `place`. Spoken
            // rather than fatal: the terminal is open and the agent is about to
            // be told what its job is, and the record is one command away from
            // inside it.
            None => eprintln!(
                "wsp: opened {seat} but could not record the {project} seat — \
                 run `wsp govern {project} --take` in it"
            ),
        }
    }

    // Who is spawning it (`wsp-249`), before the agent starts for the claim's
    // reason: a reader that sees the seat should see who put it there.
    let by = spawner(&governors, cmd_agent::my_pane().as_deref());
    record_spawner(
        store,
        &seat,
        work.task.as_deref().filter(|_| claimed && !verifying && leg_name.is_none() && piece_rec.is_none()),
        by.as_ref(),
    );
    // And on the row, where it outlives the claim (`wsp-216`): a governor's
    // work order is whose the row's review and hands are, and the claim — the
    // other copy — is gone once the agent is ended, while the review it left
    // is still standing.
    if let (Some(task), Some(scope)) = (
        work.task.as_deref().filter(|_| claimed && !verifying && leg_name.is_none() && piece_rec.is_none()),
        by.as_ref().and_then(|b| b.get("scope")).and_then(Value::as_str),
    ) {
        if let Some(mut t) = store.task(task) {
            let _ = crate::log::note(store, &mut t, &format!("{}{scope} · {seat}", cmd_govern::ORDERED_BY));
        }
    }

    // A slot is for an agent. `--govern` without `--agent` would record a
    // position and leave a shell sitting in it, which is a seat that answers
    // for raised hands and cannot read one.
    let mut started: Option<String> = None;
    let mut told = false;
    let mut ordered = false;
    // The sent-back reasons the work order carries, recorded once it is taken.
    let mut back = String::new();
    if args.has("agent") || governing.is_some() {
        let name = subject.clone();
        let how = agent_commands::of(&kind);
        // The work order, decided *before* the agent starts rather than after
        // it is listening. It used to be computed below, next to the sentence
        // that delivers it, which was right while every kind was told; a kind
        // that takes its order in argv needs it in hand at `args` time. What
        // decides it has not changed and is still nothing about the backend:
        //
        // A task gives an agent something to be told, and so — since
        // robustness-048 — does a project it is being made custodian of. A bare
        // project workspace is still what the line here used to say of all of
        // them: a place to work rather than an instruction, with `f` in the
        // panel the key that turns one into the other. What changed is that
        // `--govern` is an instruction, and it is the custodial one.
        //
        // What `core-032` changes is not the sentence but whether it is true: a
        // kind that would otherwise arrive with an empty context has its brief
        // written where its own runtime will load it, and then the same
        // sentence every other spawn says is true for it too.
        //
        // Written here rather than before the seat opened, because this is the
        // first moment there is anything to say: the claim has landed, so the
        // brief is about this task rather than about an empty seat.
        let laid = match (&brief_at, work.task.is_some() || governing.is_some() || checking.is_some()) {
            (Some(path), true) => lay_brief(place, store, &work, &seat, cwd.as_deref(), path),
            _ => Laid::Elsewhere,
        };
        let order = match (&work.task, &governing) {
            // A check's order, folded for the verifier's reasons below.
            _ if checking.is_some() => checking
                .as_ref()
                .and_then(|(l, at)| crate::cycle::check_order(store, l, *at))
                .map(|o| crate::util::fold(&o)),
            // The whole order, folded to one line: it is self-contained, so a
            // kind with an empty context needs no second fetch, and one line is
            // what a kind taking its order in argv can carry at all.
            (Some(t), _) if verifying => {
                store.find_task(t).map(|m| crate::cycle::verifier_order_line(store, &m))
            }
            (Some(t), _) if packet_start => Some(match leg_name.as_deref() {
                Some(l) => crate::packet::leg_order(t, l, leg_last),
                None => {
                    back = sent_back_note(store, t);
                    format!("{}{back}", crate::packet::order_in(store, t, crate::cmd_checkout::Flow::of_task(store, t)))
                        + &crate::duplicate::moved_note(store, t, cwd.as_deref())
                }
            }),
            (Some(t), _) if piece_rec.is_some() => Some(crate::piece_seat::order_line(
                t,
                piece_rec.as_ref().map_or(0, |p| p.n),
                route(how, laid) == Route::Fetch,
            )),
            (Some(t), _) if leg_name.is_some() => Some(leg_seat::order_line(
                t,
                leg_name.as_deref().unwrap_or_default(),
                route(how, laid) == Route::Fetch,
                leg_last,
            )),
            (Some(t), _) => {
                back = sent_back_note(store, t);
                Some(format!(
                    "{}{}{back}",
                    handover(t, Handover::Spawned, route(how, laid)),
                    inherited(t, cwd.as_deref()),
                ) + &crate::duplicate::moved_note(store, t, cwd.as_deref()))
            }
            (None, Some(p)) => Some(handover(p, Handover::of_seat(p), route(how, laid))),
            (None, None) => None,
        };
        // A by-merge member opens its own PR (`wsp-1013`): the seat that
        // submits the row, so no verifier, check, piece or earlier leg.
        let submits = !verifying && checking.is_none() && piece_rec.is_none() && (leg_name.is_none() || leg_last);
        // A leg's or a piece's order is its own text: what was sent back since
        // and reached no seat goes after it (`wsp-1042`, `wsp-1045`).
        let own_text = |t: &crate::model::Task| match (leg_name.as_deref(), &piece_rec) {
            (Some(l), _) => crate::cycle::leg_sent_back_order(t, l),
            (None, Some(p)) => crate::cycle::piece_sent_back_order(t, p.n),
            (None, None) => None,
        };
        let order = match &work.task {
            Some(t) if !verifying && (leg_name.is_some() || piece_rec.is_some()) => {
                back = store.find_task(t).and_then(|t| own_text(&t)).unwrap_or_default();
                order.map(|o| o + &back)
            }
            _ => order,
        };
        let order = match &work.task {
            Some(t) if submits => order.map(|o| crate::by_merge::member_order(store, t, o)),
            _ => order,
        };
        // Only for a kind that takes it that way. Handing it to a kind that is
        // told instead would put the whole work order on a command line where
        // nothing reads it and every byte of it is visible in `ps`.
        let in_args = how.order_in_args();
        // The seat is passed in because the agent is named after it, and it can
        // be passed in because `open` has happened above: the port splits opening
        // a seat from starting an agent in it, so wsp holds the seat before
        // there is anything sitting there to ask. That ordering is what makes
        // the handle knowable in advance rather than discovered afterwards.
        let spawn = crate::agent_commands::Spawn {
            full: args.has("full"),
            subagents: args.has("subagents"),
            packet: packet_start,
            name: &name,
            seat: &seat,
            model: model.as_deref(),
            effort: effort.as_deref(),
            order: match in_args {
                true => order.as_deref(),
                false => None,
            },
            resume: None,
            // Only a brief that was written: a flag naming a file that is not
            // there would be silence in pi, and `route` has already sent that
            // spawn the old way.
            brief: brief_at.as_deref().filter(|_| laid == Laid::Written),
            profile: None,
        };
        let mut spawn_args = how.args(&spawn);
        // The primary seat and each governor get a settings file of their own
        // (`wsp-473`); everyone else gets theirs below. One `--settings` a
        // seat: every file carries the Bash kill guard (wsp-691).
        let role = match args.has("govern") {
            true => crate::cmd_role::settings_args(&kind, work.list.as_deref().or(work.project.as_deref()), work.primary),
            false => Vec::new(),
        };
        let has_role = !role.is_empty();
        add_before_order(&mut spawn_args, role);
        // A retro seat is told to search every project's rows; it gets the
        // read-only verbs that do it (compounding-614). A member seat gets
        // `wsp check <its row> --set`, which wsp limits itself (wsp-681).
        let row_tags = work.task.as_deref().and_then(|t| store.find_task(t)).map(|t| t.tags).unwrap_or_default();
        let member_row = work
            .task
            .as_deref()
            .filter(|_| args.has("agent") && !args.has("govern") && !verifying && checking.is_none() && leg_name.is_none() && piece_rec.is_none());
        if !has_role {
            add_before_order(&mut spawn_args, crate::cmd_role::seat_spawn_args(&kind, member_row, verifying, &row_tags, &store.state));
        }
        let agent = Agent { kind: kind.clone(), name: name.clone(), args: spawn_args, key };
        let far_start = args.get("on").is_some();
        // Two waits, and they are different questions: `start` comes back when
        // the agent exists, `wait_ready` when it will listen. Both are inside
        // `start_agent` now, because the thing worth retrying is the pair — an
        // agent that started and then died failed the spawn exactly as one that
        // never started did, and only the second wait can tell.
        // A sandbox seat's new tree is trusted before claude starts in it, so it
        // reaches its first turn with no folder-trust dialog (`wsp-466`).
        if kind == "claude" && !far_start {
            let sandbox = crate::cmd_sandbox::dir_of(store);
            match cwd.as_deref().map(|c| match sandbox {
                Some(_) => crate::local_trust::trust(sandbox, c),
                None => crate::local_trust::trust_home(&store.state, c),
            }) {
                Some(Ok(Some(said))) => eprintln!("wsp: {said}"),
                Some(Err(why)) => eprintln!("wsp: {why}; the seat may stop at Claude Code's folder-trust dialog"),
                _ => {}
            }
        }
        // Under a host with events (`WSP_HOST=manager`) a work order that is
        // told rather than put in argv goes in the `seat.spawn` itself, and
        // the spawn waits for it to be heard taken (4.3): no readiness poll,
        // no screen read, no look for a turn. `None` is the in-process host.
        // Under `WSP_ORDERS=store` the work order is an order in the store,
        // sent once the seat has started and delivered by the daemon's worker
        // (wsp-126, [`start_stored`]).
        let heard = match (&order, in_args) {
            (Some(text), false) if crate::orders::mode() == crate::orders::Mode::Store => Some(start_stored(
                place,
                how,
                &spawn,
                &agent,
                &kind,
                text,
                &spawn_patience(far_start),
                &Stored::new(store),
            )),
            (Some(text), false) => start_ordered(place, &spawn, &agent, &kind, text, &spawn_patience(far_start)),
            _ => None,
        };
        match heard {
            Some(Ok(())) => {
                started = Some(kind.clone());
                ordered = true;
                told = true;
            }
            // The manager said no: nothing is coming to the seat, so the
            // terminal it opened is closed and a member's claim let go, and
            // the row can be seated again (wsp-040: an empty terminal held
            // the claim of a row the manager would never start).
            Some(Err(Unordered::Denied(e))) => {
                eprintln!("wsp: {kind} did not start in {seat}: {e}");
                let member = claimed && !verifying && leg_name.is_none() && piece_rec.is_none();
                denied(place, store, &seat, member);
            }
            Some(Err(Unordered::Start(e))) => {
                eprintln!("wsp: {kind} did not start in {seat}: {e}");
                unreached(how, place, &spawn);
            }
            Some(Err(why)) => {
                started = Some(kind.clone());
                ordered = true;
                match why {
                    // Answered and not taken: nobody holds it now.
                    Unordered::Refused(e) => {
                        eprintln!("wsp: agent started but not working on it: {e}");
                        eprintln!("wsp: send it again with `wsp tell {seat} -`");
                    }
                    // The manager still asks under its id: owing it too
                    // would send it twice.
                    Unordered::Unanswered(e) | Unordered::Start(e) | Unordered::Denied(e) => {
                        eprintln!("wsp: agent started but not working on it: {e}");
                    }
                }
                unreached(how, place, &spawn);
            }
            None => match start_agent(place, how, &spawn, &agent, &kind, &spawn_patience(far_start)) {
            Ok(()) => {
                started = Some(kind.clone());
                // A task gives an agent something to be told, and so — since
                // robustness-048 — does a project it is being made custodian of.
                // A bare project workspace is still what the line here used to
                // say of all of them: a place to work rather than an
                // instruction, with `f` in the panel the key that turns one
                // into the other. What changed is that `--govern` is an
                // instruction, and it is the custodial one.
                if let Some(text) = &order {
                    ordered = true;
                    match in_args {
                        // Already delivered: it went out on the command line
                        // with the agent, so there is nothing to send and a
                        // send would say it twice. The turn it starts is the
                        // agent's own doing and wsp has no submit to press, so
                        // there is nothing here to confirm either — which is
                        // the point of argv rather than a gap in it. See
                        // `agent_commands::Kind::order_in_args`.
                        true => told = true,
                        // Through the kind rather than through the port.
                        // Readiness is established above, and *how* a sentence
                        // reaches an agent of this kind — its own channel, or
                        // the backend typing at it — is the one decision this
                        // file must not make; see `agent_commands`.
                        false => match confirm_turn(place, how, &spawn, text, &spawn_patience(far_start)) {
                            Ok(()) => told = true,
                            Err(e) => {
                                eprintln!("wsp: agent started but not working on it: {e}");
                                // The repair first, and spelled so it can be
                                // pasted. The pane, not the task: a task names
                                // its holder, and a verifier's task is held by
                                // the member it reads (`wsp-252`).
                                eprintln!("wsp: {}", repair_line(place, &seat));
                                unreached(how, place, &spawn);
                            }
                        },
                    }
                }
            }
            Err(e) => {
                // A far start that never became ready is, on a machine whose
                // display sleeps, a renderer that cannot start (wsp-583):
                // say that, not the symptom.
                let e = match args.get("on").and_then(|on| store.machine(&on)) {
                    Some(m) => {
                        // Ready by the screen means the display is no cause (wsp-589).
                        let seen = place.state(&seat).is_ok_and(|s| s.will_take_a_prompt() || s.turn_in_flight());
                        crate::far::with_far_cause(e, &m, &crate::far::Ssh, seen)
                    }
                    None => e,
                };
                eprintln!("wsp: {kind} did not start in {seat}: {e}");
                unreached(how, place, &spawn);
            }
        },
        }
    }

    // The session the agent is running under, recorded now that there is one.
    //
    // The claim above ran *before* `start` — that ordering is this file's and is
    // deliberate, because the agent reads the claim in its `SessionStart` brief
    // — so the binding it wrote could not carry a session, and until 2026-08-17
    // none ever did. This is the first moment anything can, and it is the moment
    // the value is cheapest: the backend has just been asked whether the agent
    // is ready, so it plainly has an opinion about what is in the seat.
    //
    // Best-effort, and silent. A backend that cannot say yet leaves the field
    // empty. Under a manager it always does here (wsp-1171): the census reads
    // `said.json`, which holds no session, and the session arrives in the
    // `seat.spent` the fold learns it from (`fold::learn_sessions`), which is
    // why nothing here waits or complains.
    if started.is_some() {
        if let Ok(rows) = place.census() {
            cmd_agent::learn_sessions(
                store,
                rows.seats()
                    .filter(|r| r.seat == seat)
                    .map(|r| (r.seat.as_str(), r.session.as_str(), r.agent.kind.as_str())),
            );
        }
    }

    if let Some(t) = work.task.as_deref().filter(|_| told && !back.is_empty()) {
        match (leg_name.as_deref(), &piece_rec) {
            (Some(l), _) => crate::cycle::leg_sent_back_order_taken(store, t, l, &back),
            (None, Some(p)) => crate::cycle::piece_sent_back_order_taken(store, t, p.n, &back),
            (None, None) => crate::cycle::sent_back_order_taken(store, t, &back),
        }
    }
    drop(starting);

    if args.json() {
        println!(
            "{}",
            json!({
                // One handle where there were two. A backend seat is the pane id
                // this printed as `pane` before, so a caller doing
                // `wsp release --pane $(...)` reads the same string out of a
                // different key; what has gone is `workspace`, which was backend's
                // second id and is not something the port hands back.
                "seat": seat.as_str(),
                "task": work.task,
                "project": work.project,
                // The slot taken, for a custodial spawn: `wsp spawn --primary
                // --json` is read by a button, and this is the field that says
                // the seat it pressed for is the one it got.
                "scope": governing,
                "cwd": cwd,
                "agent": started,
                "told": told,
            })
        );
    } else {
        let what = match &started {
            Some(kind) => format!("{kind} in {seat}"),
            None => format!("a terminal in {seat}"),
        };
        println!("  {}", p.dim(&format!("opened {what}{}", match &cwd {
            Some(c) => format!(" · {}", util::contract(&util::expand(c))),
            None => String::new(),
        })));
        // What the bare form did not do, said beside what it did. The synopsis
        // used to promise an agent for every spawn, and the sentence this
        // prints on success — "opened a terminal in w5Q:p1" — is true while
        // telling none of the story: three governors read it as somebody
        // working and left a claimed task sitting idle behind a shell prompt.
        // One dim line, on a verb run once per spawn rather than once per
        // request, against a lost governor turn every time it goes unread.
        if started.is_none() && !args.has("agent") && governing.is_none() {
            println!("  {}", p.dim("no agent in it — --agent starts one"));
        }
        if told {
            println!("  {}", p.dim("told it what it is holding"));
        }
    }
    // An agent asked for and not started is a failure however well the seat
    // went: the caller wanted somebody working, and there is nobody.
    if (args.has("agent") || governing.is_some()) && started.is_none() {
        return 1;
    }
    // And a work order that started no turn is the same failure one step later,
    // which is robustness-035 and is the reason this line exists. The seat is
    // open, the claim is written and the agent is alive — all of it true, none
    // of it work — so an exit code is the only thing left that a queue spawning
    // unattended can read. Saying so in the status is what stops a governor
    // concluding the night is under way.
    if ordered && !told {
        return 1;
    }
    0
}

/// `wsp govern <scope> --rotate` — the handover as one verb, and the
/// custodian's last act.
///
/// **The rule the verb encodes: nothing is ended on a promise.** Rotation used
/// to be a three-step instruction in this work order — pass the verdict with
/// `go`, run `spawn -p <scope> --govern`, end your session. The composition was
/// right against the alternatives and wrong in one specific way: it had a step
/// that could half-succeed. `spawn` seats the successor and starts its agent,
/// and the work order can then sit unsent in the composer — observed on an
/// ordinary spawn on 2026-08-25, detected (`hand_over` names it, non-zero), and
/// not repaired, because the third step was a separate instruction to an agent
/// that had already decided it was finished. The slot was filled, so no vacancy
/// fired; the successor held no order; the sentence naming the repair printed
/// into a pane that was closing. Detected was not good enough: the seat-stalled
/// wake fires on exactly this shape but is addressed *above* the seat, so an
/// unattended night woke a person five minutes later instead of nobody at all.
///
/// So one verb does all of it, in an order where every failure degrades to
/// *the predecessor is still seated*:
///
/// 1. Seat the successor and start its agent — [`place.open`], brief,
///    [`start_agent`], exactly as any custodial spawn.
/// 2. Confirm a turn started on the handover — [`confirm_turn`], with one
///    resend of the same order before giving up.
/// 3. Only then move the slot and let go.
///
/// Failing at 2 leaves the caller seated, says what it found, exits non-zero.
/// There is no restore path because nothing needs restoring: **the slot moves
/// last**, where `spawn --govern` evicts the incumbent up front. Holding the
/// seat until the successor's first turn also removes the vacancy window the
/// up-front eviction opens, which is what makes it strictly better than both
/// the old composition and the `--handover` flag argued down before core-049.
///
/// One kind of successor is refused outright: a kind whose work order travels
/// in argv (`opencode`). There is nothing to confirm against — "the turn it
/// starts is the agent's own doing, and wsp has no submit to press", as
/// [`agent_commands::Kind::order_in_args`] puts it — so a rotation into one
/// could only move the slot on a promise, which is the thing this verb refuses
/// to do. Rotate with a kind wsp can hear from.
///
/// # The ending is the predecessor's own act, carried out by wsp
///
/// A verb that ends the pane it runs in cannot report what happened, so the
/// caller's despawn is not done inline. Until `wsp-128` it was handed to the
/// successor: its brief said `run wsp despawn --pane <from>`. On the first
/// rotation onto a Claude Code seat in auto mode, the permission classifier
/// refused that as one agent ending another's workload. From where it stands
/// that is correct, because a line in a brief is not authority. The predecessor
/// ran for another day.
///
/// So the ending leaves from this side. Once the slot has moved, step 4 starts
/// a detached `wsp govern <scope> --ending` ([`arrange_ending`]) in a process
/// group of its own, so the group signal that ends this seat does not reach it.
/// It waits for this process to exit and then ends this pane through
/// [`end_work`], the one ending `despawn` already has
/// ([`carry_out_ending`]). The command that started it was typed by the seat
/// being ended, so it is that seat acting on itself.
///
/// The record ([`Store::set_handover`]) still rides the store. It is written
/// the moment the successor's seat exists, read by the brief
/// ([`crate::cmd_govern::incoming`]), and cleared by `end_work` when the pane
/// it names goes. If the ending fails, the record keeps the reason
/// ([`crate::cmd_govern::ending_failed`]), and the successor's brief reports
/// it as a fact for a person. It never asks the successor to act.
///
/// `despawn` still refuses the predecessor while the record names the caller
/// as successor and the slot has not moved
/// ([`crate::cmd_govern::rotation_pending`]). An agent that decides on its own
/// to end the predecessor would kill this pane between step 2 and step 3,
/// which is a vacancy produced by the verb built to prevent one.
/// [`carry_out_ending`] makes the same check from its end.
///
/// The write happens before the agent starts, because the brief is composed at
/// start; if the rotation fails below, it is taken back — a stale record names
/// the ending of a pane that is still the seated custodian, and that must only
/// ever exist while a confirmed successor stands ready to inherit.
pub fn rotate(store: &Store, args: &Args) -> i32 {
    rotate_ending(store, args, &|scope| arrange_ending(store, scope, args))
}

/// [`rotate`] with its step 4 stated, so a test runs the verb's own choice of
/// host and records the ending rather than starting the helper that would end
/// the test runner's seat.
///
/// The successor OPENS a seat, which is a spawn — so it opens wherever a spawn
/// would, through the same one-copy choice (`compound-091`). **Through
/// [`spawn_backend`], as [`reseat`] is** (`wsp-041`, after `wsp-036`): under
/// `WSP_HOST=manager` the successor is the manager's `seat.spawn`, journalled
/// and in `wip`'s census. [`backend`] is the in-process host whatever
/// `WSP_HOST` says. A manager that does not answer is the rotation refused
/// before anything is recorded, and the caller still seated.
fn rotate_ending(store: &Store, args: &Args, end: &dyn Fn(&str) -> Result<(), String>) -> i32 {
    let place = match spawn_backend(args) {
        Ok(place) => place,
        Err(e) => {
            eprintln!("wsp: {e}");
            eprintln!("wsp: nothing moved - the seat is still yours");
            return 1;
        }
    };
    rotate_on(place.as_ref(), store, args, &Patience::default(), end)
}

/// [`rotate`] against a stated backend and clock, which is the shape every test
/// of it takes: a backend that answers from a script, and waits measured on a
/// dial rather than on the machine. `end` is step 4, handed the scope: in a
/// test it records that it was asked, where [`arrange_ending`] starts a
/// process that would end the test runner's own seat.
fn rotate_on(
    place: &dyn Place,
    store: &Store,
    args: &Args,
    wait: &Patience,
    end: &dyn Fn(&str) -> Result<(), String>,
) -> i32 {
    rotate_as(place, store, args, wait, end, Hand::Own)
}

/// `wsp-134`: the rotation a run takes itself when its barrier is passed.
///
/// Ed, 2026-09-30: once the barrier agent passes a group, wsp moves on "to the
/// next cycled governor and next group" — the steps are wsp's, and no agent
/// coordinates them. So this is [`rotate`] with the one refusal it exists to
/// make lifted: *rotation is the seat's own act*. That rule was against a
/// peer handing a position away behind its holder's back; here the holder's
/// replacement is the run's own step, decided in advance by the person the
/// seat answers to, and the predecessor is the pane the record names.
///
/// Everything else is unchanged and every failure still degrades to *the
/// predecessor is still seated*: the successor is confirmed before the slot
/// moves. The ending differs in one way. [`rotate`]'s helper waits for the
/// rotating process to exit, because that process *is* the seat; here the
/// seat is somebody else, possibly mid-turn on something it was told, so the
/// helper waits for it to stop turning — [`END_WHEN_IDLE`].
pub fn rotate_on_behalf(store: &Store, scope: &str) -> i32 {
    rotate_on_behalf_ending(store, scope, &|scope| arrange_ending_when_idle(store, scope))
}

/// [`rotate_on_behalf`] with its ending stated, for [`rotate_ending`]'s reason.
fn rotate_on_behalf_ending(store: &Store, scope: &str, end: &dyn Fn(&str) -> Result<(), String>) -> i32 {
    let governors = store.governors();
    let Some(seat) = crate::governors::seat_of_scope(scope, &governors) else {
        println!("wsp: nobody holds the {scope} seat - nothing to rotate");
        return 0;
    };
    let backends = local_backends();
    let Some((_, found)) = cmd_govern::occupant(store, &backends, &seat) else {
        println!("wsp: the {scope} seat is empty - nothing to rotate");
        return 0;
    };
    let me = found.seat.as_str().to_string();
    // The successor on the kind the seat is on now, so a run that is
    // governed from opencode is not quietly moved onto claude. `rotate_as`
    // refuses a kind whose order travels in argv, and says so.
    let kind = governors
        .get(scope)
        .and_then(|r| r.get("kind"))
        .and_then(Value::as_str)
        .filter(|k| !k.is_empty())
        .unwrap_or(DEFAULT_KIND)
        .to_string();
    // And on the tier it is on now, for `wsp-117`'s reason: this is the rotation
    // that runs at every barrier, so leaving the tier to the settings file made
    // what a run cost depend on which half of the night it passed a barrier in.
    // `rotate_as` reads the same field off the same record, and this only spells
    // out what it is for.
    let (model, effort) = cmd_govern::tier_of(&governors, scope);
    let args = Args::synth(
        "govern",
        &[scope],
        &[
            ("rotate", "true"),
            ("kind", kind.as_str()),
            ("model", model.as_deref().unwrap_or_default()),
            ("effort", effort.as_deref().unwrap_or_default()),
        ],
    );
    // Through [`spawn_backend`], for [`rotate_ending`]'s reason (`wsp-041`):
    // the run's rotation is a spawn under `WSP_HOST` like any other.
    let place = match spawn_backend(&args) {
        Ok(place) => place,
        Err(e) => {
            eprintln!("wsp: {e}");
            eprintln!("wsp: nothing moved - {me} still holds the {scope} seat");
            return 1;
        }
    };
    rotate_as(place.as_ref(), store, &args, &Patience::default(), end, Hand::Predecessor(me))
}

/// Set on the `--ending` helper [`rotate_on_behalf`] starts: wait until the
/// predecessor is not mid-turn, rather than for a process to exit.
const END_WHEN_IDLE: &str = "WSP_END_WHEN_IDLE";

fn arrange_ending_when_idle(store: &Store, scope: &str) -> Result<(), String> {
    when_idle(store, &["govern", scope, "--ending"])
}

/// End a seat that has nothing left to answer for, once it is not mid-turn:
/// `wsp despawn --pane <seat> --keep-tree`, detached, under [`END_WHEN_IDLE`].
///
/// **For a seat with no successor**, which is what a rotation's ending cannot
/// carry: that one is a handover record naming the pane replaced, and the
/// record is keyed on the scope, so writing one for a closing would overwrite
/// an ending a rotation still owes on the same scope. `wsp-208` — a finished
/// list's own governor, whose turn is very likely the one that closed the list.
///
/// **`--keep-tree`**, because a governor has no tree of its own: the one it
/// stands in is whatever its spawner stood in, a member's or a barrier's
/// (`wsp-203`), and on 2026-10-06 ending cpd-390 by hand needed this flag
/// for that reason.
pub fn end_seat_when_idle(store: &Store, seat: &str) -> Result<(), String> {
    when_idle(store, &["despawn", "--pane", seat, "--keep-tree"])
}

/// The seat of an accepted exit (`wsp-615`), ended at its `Stop`: `wsp submit
/// --end-seat <seat>`, detached, under [`END_WHEN_IDLE`] — which waits for the
/// turn to end and then runs [`crate::ending::end_exit`], its guards and its
/// confirmation, rather than a bare despawn.
pub fn end_exit_when_idle(store: &Store, seat: &str) -> Result<(), String> {
    when_idle(store, &["submit", "--end-seat", seat])
}

/// Run `wsp <argv>` detached, under [`END_WHEN_IDLE`], with its output in the
/// handover log.
fn when_idle(store: &Store, argv: &[&str]) -> Result<(), String> {
    let exe = wsp_base::util::self_exe().map_err(|e| format!("no path to this binary: {e}"))?;
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(store.handover_log())
        .map_err(|e| format!("{}: {e}", util::contract(&store.handover_log())))?;
    let err = log.try_clone().map_err(|e| e.to_string())?;
    let mut cmd = wsp_base::calls::Command::new(exe);
    cmd.args(argv)
        .env(END_WHEN_IDLE, "1")
        .env_remove(crate::base::seat::SEAT_ENV)
        .env_remove("WSP_BACKEND_PANE_ID")
        .env_remove("WSP_BACKEND_WORKSPACE_ID")
        .stdin(std::process::Stdio::null())
        .stdout(log)
        .stderr(err)
        .process_group(0);
    cmd.spawn().map(drop).map_err(|e| e.to_string())
}

/// Who is replacing a seat, and whose act it is.
///
/// **`rotate_as` took this as `Option<String>` and the third case is what made it
/// wrong.** Two of the three are a rotation — a predecessor is there to be moved
/// away from, and everything the function does is arranged around that one fact:
/// the slot moves *last*, after a successor's first turn is confirmed, so the
/// predecessor is still seated until its replacement has proved itself; a
/// handover record names it so its ending can be carried out from its own side;
/// and `despawn` refuses to end it while the rotation is in flight. A vacancy
/// has no predecessor, and every one of those three arrangements is either
/// meaningless or actively harmful — a handover record naming a pane that is
/// already gone, and a successor whose brief spends its first turn on a handover
/// from nobody.
///
/// So the third case is named rather than spelled by an empty string, because
/// **the ordering inverts for it.** There is nothing to protect, so the seat
/// record is written *before* the spawn: the successor's brief is composed at
/// start and has to find the slot already naming it, and — the reason `wsp-148`
/// asks for it — a reconciler that finds the slot filled does not open a second
/// one. If the successor never comes up that record is put back, because a seat
/// record naming a pane with nobody in it is how `wsp-114`'s three governors for
/// one run started.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Hand {
    /// `wsp govern <scope> --rotate`, typed in the seat's own pane. The pane must
    /// hold the seat; see [`rotate_as`].
    Own,
    /// The run's own rotation at a passed barrier (`wsp-134`). The predecessor is
    /// the pane the record names, and ending it waits for it to stop turning
    /// rather than for the rotating process to exit.
    Predecessor(String),
    /// `wsp-148`: the slot is standing empty — never filled, or vacated — and
    /// nobody is being moved aside.
    Vacant,
}

/// `wsp govern <scope> --reseat`: fill a slot nobody is sitting in.
///
/// **The rotate path with no predecessor, and it is [`rotate_as`] rather than a
/// second spawn because everything about the *seat* is already right there.**
/// A successor has to be opened where a spawn would open it, briefed, started,
/// confirmed and recorded as the scope's custodian, and the argument for each of
/// those living in one function is `rotate`'s own: two copies of "seat a
/// governor" is two copies of a bug, and this one already had one.
///
/// What it reads off the record rather than off its arguments, because the point
/// is to be *the seat again*:
///
/// - the **kind**, so a run governed from opencode is not moved onto claude;
/// - the **tier** (`wsp-117`), so a successor of an expensive governor is not
///   quietly started at whatever the settings file says today.
///
/// What it does not read: the spool. A seat filled into a vacancy has missed
/// whatever was held, and `unheld` says how much and where to find it rather
/// than pasting it — a successor handed four backlogged sentences has no way to
/// tell them from its own work order, and the whole of `wsp-146` is that they
/// clear on a turn rather than on a read.
pub fn reseat(store: &Store, scope: &str) -> i32 {
    let governors = store.governors();
    let kind = seat_kind(&governors, scope);
    if !crate::place_compound::reads_kind(&kind) {
        eprintln!("wsp: the {scope} seat was a {kind} governor, and compound cannot run one - nothing seated");
        return 1;
    }
    let args = reseat_args(&governors, scope);
    // **Through [`spawn_backend`], as `wsp spawn` is** (`wsp-036`): under
    // `WSP_HOST=manager` the successor is the manager's `seat.spawn`, under
    // its key, journalled and in `wip`'s census. [`backend`] is the
    // in-process host whatever `WSP_HOST` says, and retro-2's cpd-241 was
    // started that way, behind the manager's back. A manager that does not
    // answer is the reseat failed, said on the seat, never the in-process host
    // in its place.
    let place = match spawn_backend(&args) {
        Ok(place) => place,
        Err(e) => {
            eprintln!("wsp: {e}");
            cmd_govern::reseat_failed(store, scope, &format!("no seat could be opened: {e}"));
            return 1;
        }
    };
    reseat_on(place.as_ref(), store, &args, &Patience::default())
}

/// What the reseat is asked for, read off the seat's own record.
///
/// **Split out because it is the half that can be wrong without a terminal.**
/// Both fields come from `governors.json` and both default rather than fail: a
/// record written before this row existed has no tier, and a successor started
/// at `None` is a successor started exactly as the spawn that filled the seat
/// was — so an absent field is the old behaviour, not a lost one.
fn reseat_args(governors: &BTreeMap<String, Value>, scope: &str) -> Args {
    let kind = seat_kind(governors, scope);
    let (model, effort) = cmd_govern::tier_of(governors, scope);
    Args::synth(
        "govern",
        &[scope],
        &[
            ("reseat", "true"),
            ("kind", kind.as_str()),
            ("model", model.as_deref().unwrap_or_default()),
            ("effort", effort.as_deref().unwrap_or_default()),
        ],
    )
}

/// [`reseat`] against a stated backend and clock, which is the shape every test
/// of it takes — and a function rather than an inline block for the same reason
/// [`rotate_on`] is one.
fn reseat_on(place: &dyn Place, store: &Store, args: &Args, wait: &Patience) -> i32 {
    // Nothing to hand over from, so nothing to end. A closure rather than a
    // second code path through `rotate_as`, because a step that is "end
    // somebody" has to be a step somebody asked for.
    rotate_as(place, store, args, wait, &|_| Ok(()), Hand::Vacant)
}

/// `wsp agent seat --key <key>`: start this wsp's agent seat, under the start
/// the reconciler claimed on the record (`crate::repair`'s keep-alive,
/// wsp-878; docs/personal-agents.md, "Phase 1 on the hub").
///
/// **[`reseat`] for a seat that is no governor's**: opened through this
/// machine's manager ([`spawn_backend`]), started with its order, holding no
/// row and no claim. What it starts on is the person's setting
/// ([`wsp_store::agent_seat::Setting::policy`]).
///
/// **Keyed on the record, so a replay is no second seat.** It begins only on
/// the key the record holds, once ([`wsp_store::agent_seat::begin`]): a second
/// process with the same key, a key the reconciler has since replaced, or a
/// record that already names a pane exits 0 having opened nothing. The pane is
/// written to the record as soon as it is opened, before its agent starts, so
/// a pass in between finds a seat. A start that fails closes what it opened,
/// keeps the claim with why ([`wsp_store::agent_seat::start_failed`]) so the
/// next attempt backs off, and says why in `cycle.log`.
pub fn seat_agent(store: &Store, key: &str) -> i32 {
    use wsp_store::agent_seat;
    if let Some(seat) = agent_seat::read(store) {
        println!("the agent seat is {} since {} - nothing seated twice", seat.pane, seat.since);
        return 0;
    }
    if !agent_seat::begin(store, key) {
        println!("the agent seat's start {key} is not the one the record holds, or has begun - nothing seated");
        return 0;
    }
    let fail = |why: String| {
        eprintln!("wsp: agent seat: {why}");
        agent_seat_failed(store, key, &why);
        1
    };
    let setting = agent_seat::setting(store);
    if !setting.enabled {
        return fail("the agent is disabled on this wsp".into());
    }
    let Some(user) = crate::address::logged_in_user() else {
        return fail("not logged in to a hub - `wsp login` first".into());
    };
    let policy = setting.policy();
    if !crate::place_compound::reads_kind(&policy.kind) {
        return fail(format!("the agent runs on {}, and compound cannot run that kind - `wsp agent enable --kind claude`", policy.kind));
    }
    let place = match spawn_backend(&Args::synth("agent", &[], &[])) {
        Ok(place) => place,
        Err(e) => return fail(format!("no seat could be opened: {e}")),
    };
    seat_agent_on(place.as_ref(), store, key, &user, &policy, &Patience::default())
}

/// The failure of the start under `key`: kept on the record, and one line in
/// `cycle.log`.
fn agent_seat_failed(store: &Store, key: &str, why: &str) {
    wsp_store::agent_seat::start_failed(store, key, why);
    crate::repair::stamp(store, &format!("the agent seat's start {key} failed: {why}"));
}

/// [`seat_agent`] against a stated backend and clock, after it has begun.
fn seat_agent_on(
    place: &dyn Place,
    store: &Store,
    key: &str,
    user: &str,
    policy: &crate::model::Policy,
    wait: &Patience,
) -> i32 {
    let fail = |why: String| {
        eprintln!("wsp: agent seat: {why}");
        agent_seat_failed(store, key, &why);
        1
    };
    // It stands in the primary's project, for the primary's reason: a root,
    // since nowhere else may be stood in, and changes nothing there.
    let index = Index::new(store.projects());
    let cwd = match grounded(&index, primary_root(&index).as_deref()) {
        Ok(c) => c,
        Err(e) => return fail(e),
    };
    let kind = policy.kind.clone();
    let label = format!("agent:{user}");
    let name = format!("agent-{user}");
    // Its harness profile (wsp-1072): it reads and writes only its scratch and
    // runs only `wsp`. Settled before a pane is opened, so a kind that cannot
    // hold one opens nothing, and written outside the scratch it allows, so
    // the agent cannot widen it.
    let scratch = crate::scratch::path(store, &name);
    let profile = match crate::personal_agent::profile(&kind, &scratch) {
        Ok(p) => p,
        Err(e) => return fail(e),
    };
    let profile_at = profile.path(&store.state);
    let written = std::fs::create_dir_all(&scratch)
        .and_then(|()| std::fs::create_dir_all(profile_at.parent().unwrap_or(&store.state)))
        .and_then(|()| crate::store::write_atomic(&profile_at, &profile.text));
    if let Err(e) = written {
        return fail(format!("its profile could not be written to {}: {e}", profile_at.display()));
    }
    let work = Work { task: None, project: None, list: None, primary: false, label: label.clone() };
    let outside = reach(store, None, None, Some(cwd.as_str()));
    let occupant = Occupant { kind: &kind, brief: None, reach: &outside, packet: false };
    let mut open_order = order(&work, Some(cwd.as_str()), None, false, Some(occupant), true);
    open_order.env.insert("WSP_SCRATCH".into(), scratch.display().to_string());
    let seat = match place.open(&open_order) {
        Ok(seat) => seat,
        Err(e) => return fail(format!("no seat could be opened: {e}")),
    };
    crate::cycle::retire_endings(store, seat.as_str());
    if !wsp_store::agent_seat::opened(store, key, seat.as_str()) {
        let _ = place.stop(&seat);
        eprintln!("wsp: agent seat: the record no longer holds start {key} - {} closed again", seat.as_str());
        return 1;
    }
    let how = agent_commands::of(&kind);
    // Rendered from the mandate as it is now (wsp-652); its grounds are kept
    // on the record once seated, so the keep-alive re-orders only on a change.
    let grounds = crate::personal_agent::Grounds::read(store, user);
    let text = crate::personal_agent::order(&grounds);
    let in_args = how.order_in_args();
    let spawn = crate::agent_commands::Spawn {
        full: false,
        subagents: false,
        packet: false,
        name: &name,
        seat: &seat,
        model: policy.model.as_deref(),
        effort: policy.effort.as_deref(),
        order: in_args.then_some(text.as_str()),
        resume: None,
        brief: None,
        profile: Some(&profile_at),
    };
    // No row: its key is its seat's own, as a governor's is (see `seat_key`).
    let agent = Agent { kind: kind.clone(), name: name.clone(), args: how.args(&spawn), key: Some(seat_key(&seat)) };
    let started = match in_args {
        false => match start_ordered(place, &spawn, &agent, &kind, &text, wait) {
            Some(Ok(())) => Ok(()),
            Some(Err(Unordered::Start(e) | Unordered::Denied(e))) => Err(format!("{kind} did not start in {seat}: {e}")),
            Some(Err(Unordered::Refused(e) | Unordered::Unanswered(e))) => Err(format!("agent started but not working on its order: {e}")),
            None => start_agent(place, how, &spawn, &agent, &kind, wait)
                .map_err(|e| format!("{kind} did not start in {seat}: {e}"))
                .and_then(|()| {
                    confirm_turn(place, how, &spawn, &text, wait).map_err(|e| format!("agent started but not working on its order: {e}"))
                }),
        },
        true => start_agent(place, how, &spawn, &agent, &kind, wait).map_err(|e| format!("{kind} did not start in {seat}: {e}")),
    };
    if let Err(why) = started {
        // Closed before the record is put back, so no pass reads a pane the
        // record dropped as a stray it should not have.
        let _ = place.stop(&seat);
        return fail(why);
    }
    // The key first, onto the record still mid-start, which `seat_under`
    // carries over: no keep-alive pass reads the seat up and its key unkept.
    wsp_store::agent_seat::set_ordered(store, seat.as_str(), &grounds.key());
    wsp_store::agent_seat::seat_under(store, seat.as_str(), Some(&profile.line()));
    crate::repair::stamp(store, &format!("{label} seated in {seat} on {}", policy_line(policy)));
    println!("{label} seated in {seat}");
    0
}

fn policy_line(p: &crate::model::Policy) -> String {
    [Some(p.kind.as_str()), p.model.as_deref(), p.effort.as_deref()].into_iter().flatten().collect::<Vec<_>>().join(" ")
}

fn rotate_as(
    place: &dyn Place,
    store: &Store,
    args: &Args,
    wait: &Patience,
    end: &dyn Fn(&str) -> Result<(), String>,
    turn: Hand,
) -> i32 {
    rotate_through(place, store, args, wait, end, turn, &Stored::new(store))
}

/// [`rotate_as`] with the orders door the handover goes through under
/// `WSP_ORDERS=store` handed in, as [`start_stored`] takes one.
fn rotate_through(
    place: &dyn Place,
    store: &Store,
    args: &Args,
    wait: &Patience,
    end: &dyn Fn(&str) -> Result<(), String>,
    turn: Hand,
    door: &dyn FirstOrders,
) -> i32 {
    let p = Paint::new();
    let Some(needle) = args.rest.first().cloned() else {
        eprintln!("usage: wsp govern <project|worklist> --rotate");
        return 2;
    };
    let index = Index::new(store.projects());
    let Some(scope) = cmd_govern::scope_of(store, &index, &needle) else {
        eprintln!("{}", crate::util::no_such("project or worklist", &needle));
        return 1;
    };

    // Refuse when there is nothing to rotate into, by the same condition that
    // puts the rotate line in front of a custodian: `next` offers it only while
    // a group stands behind the barrier just passed, and seating a successor at
    // the end of a run seats an agent with nothing left to sequence. A project
    // scope has no run to consult, and a list that is held or not yet started
    // has groups still owed, so both rotate as usual.
    //
    // **Not for a vacancy, and the arithmetic is different rather than laxer.**
    // The refusal is about spending a seat's whole context on sequencing work
    // that does not exist. The alternative to seating one is not the money, it
    // is nobody at all for ever on a list whose own row still says `running` —
    // so a finished run whose seat has died is more in need of a reader, not
    // less, and `wsp-148`'s other half is exactly this case.
    let vacant = turn == Hand::Vacant;
    if !vacant {
        if store.worklist(&scope).is_some() {
            let over =
                crate::worklist::running_position(store, &scope).is_some_and(|pos| pos.finished());
            if over {
                eprintln!("wsp: the {scope} run is finished - there is no group left to sequence");
                eprintln!("wsp: stand down instead: wsp govern {scope} --clear");
                return 1;
            }
        }
    }

    // Rotation is the seat's own act, from the seat's own pane. Anyone else
    // running it would be handing a position away behind its holder's back,
    // and "the caller stays seated" means nothing for a caller that was never
    // seated. Off `my_pane()` and not `WSP_BACKEND_WORKSPACE_ID`/`WSP_BACKEND_PANE_ID`
    // (`compound-105`): a compound-hosted agent has neither, only the seat
    // `my_pane()` already names, and `governs` matches an exact pane on its
    // own — no separate workspace to pass beside it (`compound-095`).
    let (me, held) = match turn {
        // The run's own rotation found the pane from the seat's record.
        Hand::Predecessor(me) => (me, true),
        // Nobody holds this slot and nobody is being moved out of it, so there
        // is no caller's standing to check and no predecessor to name.
        Hand::Vacant => (String::new(), true),
        Hand::Own => match crate::place::my_pane() {
            Some(me) => (me, false),
            None => {
                eprintln!("wsp: {scope} is rotated by whoever holds its seat, from its own pane");
                return 2;
            }
        },
    };
    let governors = store.governors();
    // Checked only for `Hand::Own` — the one case where a caller could be
    // something other than the seat. `Predecessor` named its pane off the record
    // that says which scope it governs, and `Vacant` has no caller: the
    // reconciler holds no seat and is asking precisely because nobody does, so
    // there is no standing to check and nothing above to protect.
    if !held && !vacant {
        match crate::place::governs(&governors, &crate::place::Seat::new(&me)) {
            Some(held) if held == scope => {}
            Some(other) => {
                eprintln!("wsp: this pane holds the {other} seat, not {scope}");
                return 1;
            }
            // Not the seat, said precisely: named who has it when there is one to
            // name, and where an empty seat is filled from when there is not.
            // Either way this pane does not hold what it is trying to hand over,
            // and every branch here stops before anything is opened.
            None => {
                match crate::governors::seat_of_scope(&scope, &governors) {
                    Some(_) => eprintln!(
                        "wsp: the {scope} seat is held by {} - only that pane can rotate it",
                        cmd_govern::room_of(&governors, &scope)
                    ),
                    None => eprintln!("wsp: nobody holds the {scope} seat - `wsp govern {scope} --reseat` fills it"),
                }
                return 1;
            }
        }
    }

    // The successor, resolved through the same door any custodial spawn walks:
    // a scope is a project or a worklist, and `resolve` under `--govern`
    // already knows both without being told twice.
    //
    // The kind and the tier fall back to the seat's own record when the caller
    // named none. `wsp-177`: only the reconciler's and the run's callers passed
    // them, so a person's `wsp govern <scope> --rotate` started the successor
    // on the default kind at the settings file's tier. The seat is what is
    // being continued, whoever asks for it.
    let asked_kind = args
        .get("kind")
        .filter(|k| !k.is_empty())
        .or_else(|| cmd_govern::last_seat(&governors, &scope).map(|s| s.kind).filter(|k| !k.is_empty()));
    let asked_on = args.get("on");
    let mut flags: Vec<(&str, &str)> = vec![("govern", "true")];
    if let Some(k) = &asked_kind {
        flags.push(("kind", k.as_str()));
    }
    if let Some(o) = &asked_on {
        flags.push(("on", o.as_str()));
    }
    let spawn_args = Args::synth("spawn", &[scope.as_str()], &flags);
    let work = match resolve(store, &spawn_args, &index) {
        Ok(w) => w,
        Err(e) => {
            eprintln!("wsp: {e}");
            return 2;
        }
    };
    let on = match placement(store, &spawn_args) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("wsp: {e}");
            return 2;
        }
    };
    let kind = asked_kind.unwrap_or_else(|| DEFAULT_KIND.to_string());
    // The tier, off the record of the seat being replaced and not off the
    // settings file. **This is `wsp-117`'s half that is not a re-opened
    // decision**: a governor is the most expensive seat in a run, its cost grows
    // with the fleet rather than with its own work, and a rotation that handed
    // the successor "whatever the settings read now" made the cost of a run
    // depend on when in the night it was rotated. What a caller typed still wins,
    // and a record written before this field existed answers `None`, which is
    // exactly what the spawn that filled it used — so the fallback is the
    // behaviour this has always had and not a new one.
    let (was_model, was_effort) = cmd_govern::tier_of(&governors, &scope);
    let (model, effort) = (
        args.get("model").filter(|m| !m.is_empty()).or(was_model),
        args.get("effort").filter(|e| !e.is_empty()).or(was_effort),
    );
    // Before anything is opened, like every other refusal here. The evidence
    // step two turns on is a turn wsp can see; a kind whose order goes out on
    // the command line gives none, ever.
    if agent_commands::of(&kind).order_in_args() && !agent_commands::of(&kind).turn_marks_ready() {
        eprintln!(
            "wsp: {kind} takes its work order in argv, where no turn can be confirmed - \
             the slot would move on a promise"
        );
        eprintln!("wsp: rotate with a kind wsp can hear from - --kind claude");
        return 2;
    }
    // A project root, inherited; a worklist scope stands at its members'
    // root, exactly as a first custodian's seat does — and with neither, the
    // successor is refused before anything is opened, not started in the
    // caller's directory (`wsp-219`).
    let cwd = work
        .project
        .as_deref()
        .and_then(|proj| index.root_of(proj))
        .or_else(|| work.list.as_deref().and_then(|l| list_seat_root(store, &index, l)))
        .or_else(|| work.primary.then(|| primary_root(&index)).flatten());
    let cwd = match grounded(&index, cwd.as_deref()) {
        Ok(c) => Some(c),
        Err(e) => {
            let e = match (&cwd, work.list.as_deref()) {
                (None, Some(l)) => format!("{e} ({})", list_has_no_root(store, l)),
                _ => e,
            };
            eprintln!("wsp: {e}");
            if vacant {
                cmd_govern::reseat_failed(store, &scope, &e);
            }
            return 2;
        }
    };
    let subject = work
        .list
        .clone()
        .or_else(|| work.project.clone())
        .or_else(|| work.primary.then(|| crate::governors::PRIMARY.to_string()))
        .unwrap_or_default();

    let how = agent_commands::of(&kind);
    let brief_at =
        (!subject.is_empty() && how.brief_file()).then(|| brief_path(store, &subject));
    let outside = reach(store, None, work.project.as_deref(), cwd.as_deref());
    // An agent is the whole point of a rotation — a successor with no agent in
    // it is a seat that answers for raised hands and cannot read one — so there
    // is no bare-workspace case here to make this conditional.
    let occupant = Occupant { kind: &kind, brief: brief_at.as_deref(), reach: &outside, packet: false };
    let open_order = order(&work, cwd.as_deref(), on.as_deref(), false, Some(occupant), true);

    // Step 1. The seat exists before anything is recorded or started — its id
    // is half of the handover record, and the brief cannot name the ending
    // until there is a pane to address.
    let seat = match open_unbarred(place, store, &scope, &open_order) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("wsp: {e}");
            // Nothing was opened, so there is nothing to end. The failure still
            // goes on the seat: without it, `--status` said `reseating` for
            // twenty minutes about an attempt that was already over.
            if vacant {
                cmd_govern::reseat_failed(store, &scope, &format!("no seat could be opened: {e}"));
            }
            return 1;
        }
    };

    // For a vacancy the slot moves *here* rather than at step 3, and the reason
    // is the two things the other two cases have and this one does not: no
    // predecessor to keep seated, and a brief composed at start that has to find
    // the record already naming this pane.
    //
    // **It is also the guard `wsp-148` asks for.** The reconciler claims the
    // record before it starts this process, and a claim alone is not enough —
    // the claim expires, and the pass after that would find a slot naming a pane
    // with no agent in it and seat a second successor. Writing the record first
    // means the second pass finds a filled slot and does nothing.
    //
    // **And it is put back on every way out.** `wsp-114` is three governors for
    // one run, and the shape it happened in is a spawn that opened a pane whose
    // agent never came up while the record went on naming the pane before it. A
    // record restored to what it was says "still empty", which is the truth and
    // is what the next pass acts on; a record left naming a dead pane reads as
    // filled to every surface that cannot ask the backend.
    let vacated = vacant.then(|| store.governors().get(&scope).cloned());
    if vacant {
        // Both refusals here write nothing to governors.json, so `put_back`
        // restores the record it found. It is still the way out because it
        // ends the pane and records the failure. This path used to return with
        // the pane still open, a stray that only `wsp despawn` could find.
        let Some(ws_new) = place.room(&seat) else {
            eprintln!("wsp: {} opened but its workspace could not be read - nothing was recorded", seat.as_str());
            let why = format!("{} opened but its workspace could not be read", seat.as_str());
            put_back(store, place, &scope, &seat, vacated.as_ref(), &None, &why);
            return 1;
        };
        // [`open_unbarred`] has passed over what it could, so a refusal here
        // is a backend with no other pane to give, or a room that verified.
        if let Err(v) = cmd_govern::take(store, &scope, &ws_new, seat.as_str()) {
            eprintln!("{}", v.refusal(&scope));
            let why = format!("{} verified {} and may not hold a seat", seat.as_str(), v.member);
            put_back(store, place, &scope, &seat, vacated.as_ref(), &None, &why);
            return 1;
        }
        cmd_govern::note_started(store, &scope, &kind, model.as_deref(), effort.as_deref());
    } else {
        // A rotation moves the seat only at step 3, after the successor has been
        // told it is the custodian and has started on that. So the refusal
        // `take` would make there is asked here too, before anything is told:
        // a successor refused after its first turn is an agent running a
        // custodian's order for a seat it will never hold.
        if let Some(v) = cmd_govern::ever_verified(store, "", seat.as_str()) {
            eprintln!("{}", v.refusal(&scope));
            let _ = place.stop(&seat);
            eprintln!("wsp: nothing moved - the {scope} seat is still yours");
            return 1;
        }
        // The record goes down before the agent starts, because the successor's
        // brief is composed at start and the ending has to already be in it. Taken
        // back on every failure below: between this line and a confirmed turn, the
        // record is a promise, and a promise wsp failed to keep must not survive
        // as somebody's standing instruction to end a seated custodian's pane.
        store.set_handover(&scope, json!({ "from": me, "to": seat.as_str(), "since": util::now_iso() }));
    }

    let laid = match &brief_at {
        Some(path) => lay_brief(place, store, &work, &seat, cwd.as_deref(), path),
        None => Laid::Elsewhere,
    };
    let order_text = handover(&subject, Handover::of_seat(&subject), route(how, laid));
    // A seat seated into a vacancy is also told what it missed, and told the
    // *size* of it rather than the contents. See `unheld`.
    let text = match vacant {
        true => format!("{order_text}\n\n{}", unheld(store, &scope)),
        false => order_text,
    };
    let in_args = how.order_in_args();
    let spawn = crate::agent_commands::Spawn {
        full: false,
        subagents: false, packet: false,
        name: &subject,
        seat: &seat,
        model: model.as_deref(),
        effort: effort.as_deref(),
        order: match in_args {
            true => Some(text.as_str()),
            false => None,
        },
        resume: None,
        brief: None,
        profile: None,
    };
    let mut spawn_args = how.args(&spawn);
    add_before_order(&mut spawn_args, crate::cmd_role::settings_args(&kind, Some(&scope), work.primary));
    // A governor has no row: its key is its seat's own (see `seat_key`).
    // **Never `spawn_key` on the scope** (`wsp-1036`): a scope is a project or
    // a list, never a row, so a row lookup on it only ever answered by the
    // title search, and `retro-11d` named the one open row whose title
    // mentioned the run. The successor went out keyed `wsp-1032/<n>`, the
    // fold bound the governor's pane to that member, and the run read the
    // member as seated and could not start it.
    let agent = Agent { kind: kind.clone(), name: subject.clone(), args: spawn_args, key: Some(seat_key(&seat)) };

    // Step 2. Started, then heard from: a turn running is the only evidence
    // that the handover was taken, and everything after this point depends on
    // it having been. Under a host with events the order goes in the
    // `seat.spawn` and both are heard rather than polled for (4.3).
    //
    // Under `WSP_ORDERS=store` the handover is an order in the store, as the
    // spawn's first order is (wsp-762, [`start_stored`]): the seat is started,
    // `order.send { first: true }` goes once the store holds it, and the answer
    // is the order's. `acknowledged` is taken; `failed` is the handover not
    // taken, and the unanswered is the delivery worker's.
    let stored = !in_args && crate::orders::mode() == crate::orders::Mode::Store;
    let (started, handed) = match in_args {
        false if stored => match start_stored(place, how, &spawn, &agent, &kind, &text, wait, door) {
            Ok(()) => (Ok(()), Some(Ok(()))),
            Err(Unordered::Start(e) | Unordered::Denied(e)) => (Err(e), None),
            Err(Unordered::Refused(e) | Unordered::Unanswered(e)) => (Ok(()), Some(Err(e))),
        },
        false => match start_ordered(place, &spawn, &agent, &kind, &text, wait) {
            Some(Ok(())) => (Ok(()), Some(Ok(()))),
            Some(Err(Unordered::Start(e) | Unordered::Denied(e))) => (Err(e), None),
            Some(Err(Unordered::Refused(e) | Unordered::Unanswered(e))) => (Ok(()), Some(Err(e))),
            None => (start_agent(place, how, &spawn, &agent, &kind, wait), None),
        },
        true => (start_agent(place, how, &spawn, &agent, &kind, wait), None),
    };
    if let Err(e) = started {
        eprintln!("wsp: {kind} did not start in {seat}: {e}");
        if vacant {
            // No `unreached` line: it says `wsp tell` will reach the agent if
            // it comes up, and `put_back` has just ended the seat it would be
            // in.
            put_back(store, place, &scope, &seat, vacated.as_ref(), &brief_at, &format!("{kind} did not start in {seat}: {e}"));
        } else {
            store.clear_handover(&scope);
            unreached(how, place, &spawn);
            eprintln!("wsp: nothing moved - the {scope} seat is still yours");
        }
        return 1;
    }
    if !in_args {
        let handed = handed.unwrap_or_else(|| confirm_turn(place, how, &spawn, &text, wait));
        if let Err(e) = handed {
            eprintln!("wsp: agent started but not working on it: {e}");
            if vacant {
                // **Not "send the order again", and not "has the order in its
                // composer".** Both were printed here about a seat `put_back`
                // had already ended. On 2026-10-05 that sent a governor to
                // `wsp despawn` a cpd-313 that answered `already gone`, and
                // the row that found it reported the reseat as leaving a stray.
                put_back(store, place, &scope, &seat, vacated.as_ref(), &brief_at, &e);
            } else {
                store.clear_handover(&scope);
                eprintln!("wsp: {}", repair_line(place, &seat));
                unreached(how, place, &spawn);
                eprintln!(
                    "wsp: nothing moved - the {scope} seat is still yours, and {} sits idle",
                    seat.as_str()
                );
            }
            return 1;
        }
    }

    // Step 3. The slot moves last, now that it is earned — for the two cases
    // that have a predecessor to keep seated. `take` says whom it displaced,
    // which is this pane by construction, and renames both rooms after the fact.
    if !vacant {
        let Some(ws_new) = place.room(&seat) else {
            // A backend with rooms that could not say which one this seat is in:
            // backend, with its listing unanswered. Nothing here may guess, and the
            // seat must not move onto a record that cannot name its room. So this
            // pane is still the seat, and nothing ends it. The record stays, so the
            // successor's brief keeps saying the seat is on its way. Once the move
            // is finished by hand, this pane's own `--ending` is the step that ends
            // it; the successor never is.
            eprintln!(
                "wsp: {} took the handover, but its workspace could not be read - \
                 the seat has not moved and this pane is still it",
                seat.as_str()
            );
            eprintln!("wsp: run `wsp govern {scope} --take` from {} to finish the move", seat.as_str());
            eprintln!("wsp: then `wsp govern {scope} --ending` here ends this pane");
            return 1;
        };
        if let Err(v) = cmd_govern::take(store, &scope, &ws_new, seat.as_str()) {
            store.clear_handover(&scope);
            eprintln!("{}", v.refusal(&scope));
            eprintln!("wsp: nothing moved - the {scope} seat is still yours, and {} should be ended", seat.as_str());
            return 1;
        }
        cmd_govern::note_started(store, &scope, &kind, model.as_deref(), effort.as_deref());
    }

    // Step 4. This pane's own ending, now that somebody else holds the seat.
    // Started before anything is printed: the process waits for this one to
    // exit, so the lines below still reach whoever ran the verb. A failure is
    // written onto the record, where the successor's brief reports it. The
    // successor does not act on it. A vacancy has no predecessor, so its
    // closure above is the no-op it is and there is nothing to arrange.
    let ending = end(&scope);
    if let Err(why) = &ending {
        mark_ending_failed(store, &scope, &format!("the ending could not be started: {why}"));
    }

    if args.json() {
        println!(
            "{}",
            json!({
                "rotated": !vacant,
                "reseated": vacant,
                "scope": scope,
                "successor": seat.as_str(),
                "tier": { "model": model, "effort": effort },
                // The pane wsp is ending, which is this one — and there is no
                // such pane when the slot was standing empty.
                "predecessor": if me.is_empty() { Value::Null } else { json!(me) },
                "ending": match &ending {
                    Ok(()) if vacant => json!("none"),
                    Ok(()) => json!("arranged"),
                    Err(why) => json!({ "failed": why }),
                },
            })
        );
    } else {
        println!(
            "{} {}",
            p.cyan("▣"),
            p.bold(&format!("{scope} {}", if vacant { "reseated" } else { "rotated" }))
        );
        println!("  {}", p.dim(&format!("successor in {} - its first turn is running", seat.as_str())));
        if let (true, (Some(model), Some(effort))) = (vacant, (model, effort)) {
            println!("  {}", p.dim(&format!("on the tier the seat was running at: {model}, {effort} effort")));
        }
        match &ending {
            Ok(()) if vacant => {}
            Ok(()) => println!(
                "  {}",
                p.dim("your ending is arranged: wsp ends this pane once this command exits. Nothing here is left to do")
            ),
            Err(why) => {
                eprintln!("wsp: the seat moved, but this pane's ending could not be started: {why}");
                eprintln!("wsp: `wsp govern {scope} --ending` here tries again");
            }
        }
    }
    match ending {
        Ok(()) => 0,
        Err(_) => 1,
    }
}

/// How many panes [`open_unbarred`] opens before it gives up on finding one.
const BARRED_TRIES: usize = 32;

/// Open a custodian's pane on one that has not verified (`wsp-768`): a reseat's
/// or a rotation's successor, and what `spawn --govern` seats (`wsp-1195`).
///
/// A backend can hand an id out again, and the passes recorded under it still
/// bar it. **A barred pane is held open while the next one is opened**, so its
/// id cannot be the answer again: ending it first got `cpd-186` back on every
/// tick, and `s2-state-core` ran with no list seat. All of them are ended once
/// the choice is made, and each choice goes in `cycle.log`.
///
/// A backend that repeats an id still held, or [`BARRED_TRIES`] barred panes,
/// answers with the last of them, which the caller's own refusal ends.
fn open_unbarred(place: &dyn Place, store: &Store, scope: &str, order: &Order) -> crate::place::Result<Seat> {
    let mut barred: Vec<Seat> = Vec::new();
    let opened = loop {
        let seat = match place.open(order) {
            Ok(seat) => seat,
            Err(e) => break Err(e),
        };
        crate::cycle::retire_endings(store, seat.as_str());
        let Some(v) = cmd_govern::ever_verified(store, "", seat.as_str()) else {
            if !barred.is_empty() {
                crate::store::log_line(store, &format!("{scope}: {seat} has verified nothing and is the pane chosen for the seat"));
            }
            break Ok(seat);
        };
        if barred.contains(&seat) || barred.len() + 1 >= BARRED_TRIES {
            break Ok(seat);
        }
        crate::store::log_line(
            store,
            &format!("{scope}: {seat} verified {} and may not hold the seat - opening another pane", v.member),
        );
        barred.push(seat);
    };
    for held in barred.iter().filter(|held| opened.as_ref().ok() != Some(*held)) {
        if let Err(e) = place.stop(held) {
            crate::store::log_line(store, &format!("{scope}: {held} could not be ended ({e}): `wsp despawn --pane {held}`"));
        }
    }
    opened
}

/// Undo a vacancy reseat that did not produce a seat, so the next pass sees a
/// slot that is honestly empty rather than one naming a dead pane.
///
/// **The record, the pane, and the brief — all three, and in that order.** The
/// record first, because until it is back every reader agrees the slot is
/// filled; then the pane, because a pane with no agent in it is the `gone`
/// governor row `wsp wip` was already listing five of on 2026-10-04, and the
/// reseat is the one verb that just created another; then the brief, which is
/// named for the scope and would be handed to whoever is seated next.
///
/// `was` is what the record said before the reseat took it, `None` for a scope
/// that had no record at all — which is written back as *no record*, not as an
/// empty one, because a post somebody never created is not the same fact as a
/// post somebody vacated.
///
/// **The claim stays, and the failure is recorded against it.** The reconciler
/// claims the seat before it starts this process, and releasing that claim on
/// the way out meant the very next pass tried again — right for a momentary
/// failure, and a spawn a minute for ever for a structural one.
/// `tokenhub-spec-sync` did exactly that on 2026-10-05: each attempt opened a
/// compound agent whose renderer never came up, and the seat was empty at the
/// end of all of them. The claim is the bound on that,
/// [`crate::governors::SEAT_CLAIMED_FOR`] between attempts, and `reseat_failed`
/// is what lets `wsp watch --status` say `retrying` rather than `reseating` for
/// the twenty minutes in between — a claim held by a process that has already
/// given up is not a governor on its way.
///
/// The count under `unseated` is put back exactly as found, because the seat
/// *is* still empty and the next pass counting from where this one got to is the
/// point of keeping it.
///
/// **Best effort on all three, and the record first.** A half-completed tidy that
/// turned into a refusal would stop the record being restored, which is the one
/// part that has to happen. Whether the pane was ended is said, and so is `why`,
/// on the seat and in `cycle.log` through [`cmd_govern::reseat_failed`].
fn put_back(
    store: &Store,
    place: &dyn Place,
    scope: &str,
    seat: &Seat,
    was: Option<&Option<Value>>,
    brief_at: &Option<std::path::PathBuf>,
    why: &str,
) {
    match was {
        // Verbatim, claim and all: the record goes back as it was found, which
        // is what `wsp-114`'s three governors for one run was about.
        Some(Some(rec)) => store.set_governor(scope, rec.clone()),
        // The seat was filled for the first time by this reseat, and there was
        // no record to put back. Deleting it takes the claim with it.
        Some(None) | None => {
            store.clear_governor(scope);
        }
    }
    // The port that opened it, and not a lookup for which one that was: this
    // function is only ever called on a seat `rotate_as` opened itself two lines
    // ago, so the backend is a value already in hand — and `end_work`'s fan-out
    // over `local_backends()` is for a person pointing `despawn` at an arbitrary
    // seat, which is a different question and costs a census per call.
    //
    // **Said either way** (`wsp-177`). The pane is the one part a person may
    // have to finish by hand, and they can only do that if they are told.
    let ended = match place.stop(seat) {
        Ok(()) => format!("{seat} was ended"),
        Err(e) => format!("{seat} could not be ended ({e}): `wsp despawn --pane {seat}`"),
    };
    eprintln!("wsp: the {scope} seat is standing empty again - {ended}");
    if let Some(path) = brief_at {
        let _ = std::fs::remove_file(path);
    }
    // And then written onto whichever record survived — after the restore rather
    // than inside it, because a scope with no record at all is not one the
    // reconciler will ask about again until a running list or a backlog brings
    // it back, and a claim nobody reads bounds nothing.
    cmd_govern::reseat_failed(store, scope, &format!("{why}; {ended}"));
}

/// What a successor seated into a vacancy is told about what it walked into.
///
/// **A count and where to find it, and never the spool itself.** The brief
/// `wsp-134` §6 asks for is "the level read now plus the count held", and the
/// reason is that a seat filled into an emptiness has missed an unknown amount
/// of other people's business: pasting it in would spend a fresh context on
/// sentences whose authors are not in the room and cannot be asked what they
/// meant, while naming the size of it tells the successor that the backlog is
/// there and that `wsp watch --drain` is how to read it.
///
/// The two readings are cheap and both already exist: the wake record's own
/// counters, and the run's position. The position is there because "the level
/// read now" for a run is not a count of messages, it is which group the run
/// stands at — a successor that starts by reading that is not re-deriving it.
fn unheld(store: &Store, scope: &str) -> String {
    let watches = store.watches();
    let rec = watches.get(&crate::wake::key_for(scope));
    let held = rec
        .and_then(|r| r.get("spool"))
        .and_then(Value::as_array)
        .map(Vec::len)
        .unwrap_or(0);
    let delivered = rec.and_then(|r| r.get("delivered")).and_then(Value::as_u64).unwrap_or(0);
    let at = rec
        .and_then(|r| r.get("tick"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let where_ = match crate::worklist::running_position(store, scope) {
        Some(pos) => match (pos.at, pos.of) {
            (Some(n), of) => format!("The {scope} run stands at group {n} of {of}."),
            // `finished()` with nobody seated: the last barrier was passed and
            // nobody is left to read it.
            (None, of) => format!("The {scope} run has passed its last group of {of}."),
        },
        None => String::new(),
    };
    format!(
        "wsp seated you here because nobody was in the {scope} seat. \
         {held} line(s) are held for it and are deliberately not repeated here — \
         `wsp watch --drain` shows them and they clear when a turn comes of them, not when you read them. \
         {delivered} have already been delivered to it, the last at {at}. {where_}\n\
         You are told when something needs a decision, exactly as any custodian is."
    )
}

/// The name under which [`arrange_ending`] tells its helper which process to
/// outlive: the `--rotate` that started it.
const ROTATED_BY: &str = "WSP_ROTATED_BY";

/// Start `wsp govern <scope> --ending` detached, from the seat being ended.
///
/// **In a process group of its own.** compound ends a seat by signalling
/// compound-sup's group, and this process is in that group. A helper that
/// stayed in it would be killed by the ending it was carrying out, partway
/// through, before the claim was released or the record was cleared.
///
/// Its output is appended to `handover.log` in the state directory, because
/// nobody is reading the pane it leaves. The reason a failure lands on the
/// record names that file.
///
/// The seat variables are removed so the helper does not read itself as the
/// pane it is ending. The backend flags this rotation was given are passed on,
/// so the helper looks where the rotation looked.
fn arrange_ending(store: &Store, scope: &str, args: &Args) -> Result<(), String> {
    let exe = wsp_base::util::self_exe().map_err(|e| format!("no path to this binary: {e}"))?;
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(store.handover_log())
        .map_err(|e| format!("{}: {e}", util::contract(&store.handover_log())))?;
    let err = log.try_clone().map_err(|e| e.to_string())?;
    let mut cmd = wsp_base::calls::Command::new(exe);
    cmd.args(["govern", scope, "--ending"]);
    for flag in ["compound", "headless"] {
        if args.has(flag) {
            cmd.arg(format!("--{flag}"));
        }
    }
    cmd.env(ROTATED_BY, std::process::id().to_string())
        .env_remove(crate::base::seat::SEAT_ENV)
        .env_remove("WSP_BACKEND_PANE_ID")
        .env_remove("WSP_BACKEND_WORKSPACE_ID")
        .stdin(std::process::Stdio::null())
        .stdout(log)
        .stderr(err)
        .process_group(0);
    // Dropped rather than waited on: outliving this process is the point.
    cmd.spawn().map(drop).map_err(|e| e.to_string())
}

/// Keep the record, and write down why its ending did not happen.
fn mark_ending_failed(store: &Store, scope: &str, why: &str) {
    if let Some(mut rec) = store.handovers().remove(scope) {
        rec["failed"] = json!(why);
        rec["failed_at"] = json!(util::now_iso());
        store.set_handover(scope, rec);
    }
}

/// Hold an ending [`rotate_on_behalf`] arranged until the pane it ends is not
/// mid-turn, for up to twenty minutes. A predecessor answering something it
/// was told finishes the answer; one still turning after that is ended
/// anyway, because a seat that has been replaced and never stops is the
/// token cost this whole rotation exists to remove.
fn wait_until_idle(store: &Store, scope: &str) {
    let Some(from) = store.handovers().get(scope).and_then(|r| r.get("from")).and_then(Value::as_str).map(str::to_string)
    else {
        return;
    };
    wait_for_pane(&from);
}

/// [`wait_until_idle`] on a pane named outright — [`end_seat_when_idle`]'s,
/// which has no handover record to read it from.
pub fn wait_for_pane(from: &str) {
    let deadline = Instant::now() + Duration::from_secs(20 * 60);
    let backends = local_backends();
    while Instant::now() < deadline {
        let turning = crate::cmd_agent::locate_seat(&backends, from)
            .is_some_and(|(_, row)| row.state.turn_in_flight());
        if !turning {
            return;
        }
        std::thread::sleep(Duration::from_secs(10));
    }
}

/// `wsp govern <scope> --ending`: end the pane a handover record says was
/// replaced, from that pane's own `--rotate`, or
/// from [`rotate_on_behalf`], which waits for it to stop turning instead.
///
/// Waits first for the rotation that started it to exit, up to ten seconds, by
/// watching its own parent change. Two reasons. The rotation's last lines then
/// reach the pane before it closes. And an agent that cleans up its command's
/// process tree on the way out has already let go of this one.
///
/// Also runnable by hand from the pane being ended, which is the repair
/// [`rotate`] prints when it could not start this.
pub fn carry_out_ending(store: &Store, args: &Args) -> i32 {
    let index = Index::new(store.projects());
    let Some(scope) = args.rest.first().and_then(|n| cmd_govern::scope_of(store, &index, n)) else {
        eprintln!("usage: wsp govern <project|worklist> --ending");
        return 2;
    };
    // Empty is unset: [`seat_env_over`] empties every `WSP_` name a seat was
    // not handed, so a seat whose spawner carried this one arrives with `""`.
    if std::env::var_os(END_WHEN_IDLE).is_some_and(|v| !v.is_empty()) {
        wait_until_idle(store, &scope);
    }
    if let Some(pid) = std::env::var(ROTATED_BY).ok().and_then(|v| v.parse::<u32>().ok()) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while std::os::unix::process::parent_id() == pid && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    let tidy = |seat: &Seat, task: Option<&str>, ws: Option<&str>| swept_up(store, seat, task, ws, false);
    end_owed(backend(args).as_ref(), store, &scope, &tidy)
}

/// [`carry_out_ending`] after the wait: the part with an answer to assert.
///
/// Refuses while the slot is still the predecessor's. That is the case where
/// the move did not happen, and ending the pane then would leave the seat
/// with nobody in it.
fn end_owed(
    place: &dyn Place,
    store: &Store,
    scope: &str,
    tidy: &dyn Fn(&Seat, Option<&str>, Option<&str>) -> Leftovers,
) -> i32 {
    let Some(rec) = store.handovers().remove(scope) else {
        println!("wsp: no ending is owed on {scope}");
        return 0;
    };
    let from = rec.get("from").and_then(Value::as_str).unwrap_or_default().to_string();
    if from.is_empty() {
        store.clear_handover(scope);
        return 0;
    }
    if crate::place::governs(&store.governors(), &Seat::new(&from)).as_deref() == Some(scope) {
        let why = format!("the slot never moved off {from}, so it is still the seat");
        eprintln!("wsp: {why}");
        mark_ending_failed(store, scope, &why);
        return 1;
    }
    let despawn = Args::synth("despawn", &[], &[("pane", from.as_str())]);
    let code = end_work(place, store, &despawn, Caller::default(), tidy);
    if code != 0 {
        let why = format!(
            "`wsp despawn --pane {from}` exited {code} - see {}",
            util::contract(&store.handover_log())
        );
        mark_ending_failed(store, scope, &why);
    }
    code
}

/// `wsp despawn` — end the agent on a piece of work, and put the work down.
///
/// The other end of [`spawn`], and the reason the port has a `stop` at all: a
/// loop that starts agents one at a time and cannot end one makes despawning
/// part of the loop rather than an edge case.
///
/// # One verb, because the hand procedure was never finished
///
/// Ending an agent took three commands and nothing did all three:
///
/// ```text
/// wsp despawn <id>            ended the agent, released the claim
/// wsp checkout <id> --rm      removed the worktree
/// backend workspace close <ws>  closed the workspace the pane left behind
/// ```
///
/// Only the first is a wsp verb anybody reaches for, so the other two were done
/// by whoever noticed — which is why they were not done. What that cost is on
/// robustness-076 and is not small: eighteen worktrees and nineteen workspaces
/// left standing after one overnight batch, every one of them found by
/// accident. `wsp checkout --sweep` cannot help, because it only removes trees
/// whose task is *finished* and everything here sits at `review` by design.
///
/// So this verb does the whole ending. Two of the three are one call already —
/// closing the last pane of a workspace takes the workspace with it, measured
/// against backend 0.8.0 on 2026-08-19 and argued in `place_backend`'s module docs —
/// and the third is [`cmd_checkout::discard`], with `--rm`'s refusals and not
/// the sweep's. There is a fourth nobody had counted: a build tree under the
/// state directory is keyed on the workspace, so the workspace going takes its
/// last owner with it, and 9.6G of that residue had accumulated by 2026-08-17.
/// [`crate::cmd_verify::clear_build_key`] takes the one that has just been
/// orphaned.
///
/// **Stop first, release last** — the reverse of the list above, and the
/// argument for it is where the rule about the claim and the seat already
/// lives, in `place.rs`. This is the half of it that is code: the claim is
/// released only once the seat is gone, a seat that was *already* gone counts
/// as gone, and a backend that did not answer is neither. The tree comes after
/// both, because it is the only step that can be done later by hand.
///
/// # What it will not do
///
/// It is aimed by hand at a seat, and it stays that way. Nothing here reaps on
/// idleness: a task at `review` is not evidence its agent has stopped — `review`
/// is where everything sits, because `done` belongs to the person the work is
/// for — and an agent idle for ten minutes may be waiting on a person.
/// Robustness-051 was exactly that, and killing it would have destroyed work to
/// save a directory.
///
/// Every step reports what it *did* rather than what it attempted, including
/// the tree it decided to leave and why. That is the house fault this verb was
/// written against, and a cleanup that prints "removed" over a tree still on
/// disk is worse than one that never ran.
///
/// **It will not show you first, and `-n` is refused rather than ignored.**
/// This verb removes a working tree — the same tree, through the same
/// [`cmd_checkout::discard`] — so it was one of the five that `worklist-050`
/// found parsing `-n`, never reading it, and doing the real thing. Four of the
/// five grew a dry run; this one says it cannot, and the reason is the
/// paragraph above about reporting what was *done*.
///
/// What a despawn does is a run of steps across a live backend, each one
/// decided by the previous one's answer: the claim is released only if the seat
/// closed, the tree is taken only if nobody is standing in it and it holds
/// nothing uncommitted, the build trees go only if backend says the workspace has
/// actually gone. Every one of those is a question that can only be asked by
/// doing the step before it. A preview would therefore print what it *intends*,
/// which is exactly the sentence this verb was written to stop printing — and
/// it would be wrong on precisely the runs that matter, the ones where a tree
/// is kept because somebody turned out to be in it.
///
/// So the refusal is the honest answer, and it names the read that does work:
/// `wsp checkout <id> --rm -n` answers the tree half, which is the half people
/// are asking about when they type it. The refusal is in `main`, ahead of
/// dispatch, because a word meaning "do not act" that is answered by the verb
/// has already been answered too late.
///
/// No guard on an agent that is busy, and that is a decision rather than an
/// omission. `claim`'s live-holder guard protects you from a *third party* you
/// may not have known was there; this verb is aimed at a seat by somebody who
/// knows what is in it. What ending it costs is the session, not the work — a
/// tree holding anything uncommitted is left exactly where it is, which is the
/// whole of what [`cmd_checkout::discard`] refuses on — and the state it would
/// refuse on is the one a wedged agent reads as, which is when you most want
/// this.
///
/// `--headless` names the backend, the same flag the spawn was placed with, and
/// **wsp does not know which one a seat belongs to** — a claim records a
/// workspace, a binding records a seat id, and neither says what issued it.
/// Asking is the honest version of that gap: the alternative is to try one
/// backend and then the other, which turns "no such seat" into "no such seat
/// anywhere" and makes a stopped agent indistinguishable from a mistyped id.
/// Which record should carry it is the state-model half of the translation
/// layer (the binds note on robustness-061), and is not decided here.
pub fn despawn(store: &Store, args: &Args) -> i32 {
    if args.has("lost") {
        let pane = cmd_agent::my_pane();
        let (governs, bound) = standing_of(store, pane.as_deref());
        let me = Caller { pane: pane.as_deref(), governs: governs.as_deref(), bound, ..Caller::default() };
        return despawn_lost(store, args, me);
    }
    let keep = args.has("keep-tree");
    // [`end_seat_when_idle`]'s wait. Empty is unset, as in [`carry_out_ending`].
    if std::env::var_os(END_WHEN_IDLE).is_some_and(|v| !v.is_empty()) {
        if let Some(pane) = args.get("pane") {
            wait_for_pane(&pane);
        }
    }
    let tidy = |seat: &Seat, task: Option<&str>, ws: Option<&str>| swept_up(store, seat, task, ws, keep);
    let pane = cmd_agent::my_pane();
    let (governs, bound) = standing_of(store, pane.as_deref());
    let me = Caller { pane: pane.as_deref(), governs: governs.as_deref(), bound, live: Some(seat_is_live) };
    // Under `WSP_HOST=manager` the stop goes to the manager, which names what
    // it ended; one that does not answer is the despawn's error, "host silent".
    let place = match spawn_backend(args) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("wsp: {e}");
            return 1;
        }
    };
    end_work(place.as_ref(), store, args, me, &tidy)
}

/// What `pane` holds the slot of *now*, and whether it is a bound seat. Read by
/// [`despawn`] for the same reason the pane is: it is the one thing about the
/// caller that comes out of the environment, and [`end_work`] is tested without
/// one. Off the pane and not `WSP_BACKEND_WORKSPACE_ID` (`compound-105`): a
/// compound-hosted seat has no workspace to read, and `governs` matches an exact
/// pane on its own.
fn standing_of(store: &Store, pane: Option<&str>) -> (Option<String>, bool) {
    (pane.and_then(|p| crate::room::governs_now(store, p)), crate::cmd_role::bound_here(store, pane))
}

/// `wsp despawn <row> --lost`: let go of a row held on a machine that is not
/// coming back (`docs/remote-agents.md` section 3, "What is lost").
///
/// It releases the claim, returns the row to todo and leaves the last
/// checkpoint where it is — the seat's worktree is not touched, because it is
/// the starting point of whoever takes the row next. Nothing is said to the far
/// seat: it cannot be reached, which is the whole case. The far copy, if the
/// machine returns, is named in the machine's notes and never read.
///
/// Refused for a local seat, which has a stop that can be asked and a plain
/// `wsp despawn` that does it; "lost" is a claim about a machine, and a verb
/// that let it be made of one that is answering would release live work.
///
/// Who may run it is who may end that seat with a plain despawn
/// ([`gate_caller`], `wsp-1147`), and a seat holding a governor slot wants
/// `--force` as it does there ([`gate_slot`], `wsp-1149`). Forced, the slot is
/// vacated and the scope's brief removed, so it is seated again (`wsp-1152`).
///
/// What else [`end_work`] lets go of goes here too, once the release has
/// succeeded ([`forget_seat`], `wsp-1154`). What differs, on purpose:
///
/// - Nothing is stopped, waited on or typed: the seat cannot be reached.
/// - Every tree is kept (the row's, its legs', a check's, the far copy), and
///   nothing in one is stopped: nothing came home, so none is judged finished.
/// - The row goes to todo, so no [`crate::cycle::RESEAT_ASKED`] is written:
///   the run starts a todo row as new, and reads that line on a doing one.
/// - A closed row is not resolved to its last seat, since whether that seat
///   stands cannot be asked: `--pane` names it.
fn despawn_lost(store: &Store, args: &Args, me: Caller) -> i32 {
    let p = Paint::new();
    let index = Index::new(store.projects());
    let (seat, task) = match seat_of(store, args, &index, None) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("wsp: {e}");
            return 2;
        }
    };
    let line = match gate_caller(store, args, me, &seat, task.as_deref()) {
        Ok(line) => line,
        Err(code) => return code,
    };
    // A far seat is the one whose record names a machine (`place_compound`).
    let machine = crate::place_compound::seat_machine(store, seat.as_str());
    if machine.is_empty() {
        eprintln!("wsp: {seat} is on this seat, not on a machine that is gone — `wsp despawn` ends it; --lost is for a far seat");
        return 2;
    }
    let held = match gate_slot(store, args, &seat, "--lost --force", "release") {
        Ok(held) => held,
        Err(code) => return code,
    };
    let why = format!("lost with {machine} (seat {seat}) — the last checkpoint is in the seat's worktree");
    // A row whose claim is another seat's stays that seat's, as it does under
    // [`end_work`] (`wsp-603`). Read before the release, which clears the binding.
    let claim_is = task.as_deref().and_then(|t| cmd_agent::claim_elsewhere(store, t, seat.as_str()));
    let lost = match task.as_deref().filter(|_| claim_is.is_none()) {
        // The seat named, which on a row with two is not always the first bound.
        Some(row) => Some(release_lost_from(store, row, seat.as_str(), &why)),
        // A seat holding no claim: its binding and what it asked go.
        None => {
            let _ = cmd_agent::release_pane(store, seat.as_str());
            crate::lapse::seat_ended(store, seat.as_str());
            store.git_commit(&format!("wsp: despawn --lost {seat}"));
            None
        }
    };
    // No backend will report this seat ending, so its record is told here.
    store.end_spawned(seat.as_str(), util::epoch_secs());
    let own_task = task.as_deref().filter(|_| claim_is.is_none());
    forget_seat(store, &seat, task.as_deref(), own_task, &held, reason_given(args).as_deref(), true);
    // The slots the seat held. A plain despawn leaves the record naming the
    // seat, which the reconciler then reads as gone; a lost seat reads as
    // unreachable, which is somebody there. So the slot is emptied, and the
    // pane it remembers with it: a vacated record is still read through `last`.
    for scope in &held {
        cmd_govern::vacate(store, scope);
        store.edit_governor(scope, |rec| {
            rec.pointer_mut("/last/pane").map(|pane| *pane = json!("")).is_some()
        });
    }
    // The claim is let go of, so the despawn has happened: its line, as
    // [`end_work`] writes one.
    crate::store::log_line(store, &format!("{line} [--lost, with {machine}]"));
    let far = lost.as_ref().and_then(|l| l.far.clone());
    if args.json() {
        println!("{}", json!({ "seat": seat.as_str(), "machine": machine, "task": task, "far_copy": far, "tree": "kept" }));
    } else {
        match (&task, &claim_is) {
            (Some(t), Some((_, holder))) => println!("  {}", p.dim(&format!("{t} stays claimed: {holder} holds it"))),
            (Some(t), None) => println!("  {}", p.dim(&format!("released {t} — back to todo; its worktree on the seat is kept as it was"))),
            (None, _) => println!("  {}", p.dim("it was holding nothing")),
        }
        if let Some(at) = far {
            println!("  {}", p.dim(&format!("{machine}'s copy ({at}) is named in its notes, and is not read")));
        }
    }
    0
}

/// What [`release_lost`] let go of.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lost {
    /// The seat that held the row's claim.
    pub seat: String,
    /// The machine that seat is on; empty for a seat on this one.
    pub machine: String,
    /// Where the far copy of the row's tree is, when the machine's notes now name it.
    pub far: Option<String>,
}

/// Let go of the claim on `row` without asking its seat anything: the claim and
/// the seat's binding go, the row returns to todo with `why` as the line in its
/// `## Log`, what the seat asked is closed, and the seat's worktree is left
/// exactly as it is, the starting point of whoever takes the row next. If the
/// seat is on a machine, that machine's notes name the far copy, which is never
/// read.
///
/// The one body of `wsp despawn <row> --lost` and of the daemon's lapsed-claim
/// pass (`wsp-411`). It takes no `Args` and does not judge whether the seat
/// is lost: the verb refuses a local seat and the pass only reaches a claim
/// whose lease has run out.
pub fn release_lost(store: &Store, row: &str, why: &str) -> Result<Lost, String> {
    let claim = store.claims().get(row).cloned();
    let seat = store
        .panes_for_task(row)
        .first()
        .cloned()
        .or_else(|| claim.as_ref().and_then(|c| ["workspace_id", "workspace", "workspace_label"].iter().find_map(|k| c.get(k).and_then(|x| x.as_str()).filter(|s| !s.is_empty()).map(String::from))))
        .ok_or_else(|| format!("nothing holds {row}"))?;
    Ok(release_lost_from(store, row, &seat, why))
}

/// [`release_lost`] for a seat already named.
fn release_lost_from(store: &Store, row: &str, seat: &str, why: &str) -> Lost {
    let seat = seat.to_string();
    let machine = crate::place_compound::seat_machine(store, &seat);
    cmd_agent::release_pane_because(store, &seat, why);
    // A claim no binding stood for — what a backend restart leaves — is still a claim.
    if store.claims().contains_key(row) {
        cmd_agent::hand_off(store, row, None, why);
    }
    crate::lapse::seat_ended(store, &seat);
    let _ = std::fs::remove_file(brief_path(store, row));
    if let Some(mut t) = store.task(row) {
        if t.status() == crate::model::Status::Doing {
            t.set_status(crate::model::Status::Todo);
            t.touch();
            let _ = store.save_task(&t);
        }
    }
    let mut far = None;
    if !machine.is_empty() {
        if let Some(mut m) = store.machine(&machine) {
            let at = match m.exec_dir.trim_end_matches('/') {
                "" => "its exec_dir".to_string(),
                d => format!("{d}/trees/{row}"),
            };
            if !m.body.is_empty() && !m.body.ends_with('\n') {
                m.body.push('\n');
            }
            m.body.push_str(&format!(
                "- {} lost {row} (seat {seat}): its copy, if it returns, is at {at} — never read automatically\n",
                util::now_iso()
            ));
            let _ = store.save_machine(&m);
            far = Some(at);
        }
    }
    store.log_event("task-lost", json!({ "id": row, "seat": seat, "machine": machine, "why": why }));
    store.git_commit(&format!("wsp: release {row} (lost)"));
    Lost { seat, machine, far }
}

/// Let go of `row`'s claim held by `seat`, which every backend has reported
/// gone (`wsp-344`): the binding and the claim go with `why` on the row's
/// `## Log`, what the seat asked is closed, and nothing else — not the status,
/// not the tree. The act behind [`crate::cycle::Seats::release_gone`], which
/// is how the repair tick (engine) reaches it.
pub fn release_gone(store: &Store, row: &str, seat: &str, why: &str) {
    cmd_agent::release_pane_because(store, seat, why);
    // A claim no binding stood for is still a claim.
    if store.claims().contains_key(row) {
        cmd_agent::hand_off(store, row, None, why);
    }
    crate::lapse::seat_ended(store, seat);
}

/// Which pane is running this despawn, and what it holds the seat of.
///
/// Two facts about the caller rather than one, because two of this verb's
/// refusals turn on who is asking: ending the pane you are standing in, and
/// ending the pane you are in the middle of taking a seat from. Both arrive as
/// arguments for the reason on [`end_work`] — a test that had to export
/// `WSP_BACKEND_PANE_ID` to reach them would be changing a process-wide variable
/// every other test can see.
#[derive(Default, Clone, Copy)]
struct Caller<'a> {
    /// This process's seat, or `None` for a caller standing outside one.
    pane: Option<&'a str>,
    /// The scope whose slot this pane sits in at this moment. During a rotation
    /// this is the fact that changes: `None` until the slot moves, the scope
    /// afterwards.
    governs: Option<&'a str>,
    /// Whether the pane is a member, verifier or check seat's (`wsp-473`).
    bound: bool,
    /// Whether a seat is still standing, for a closed row's last seat
    /// ([`closed_row_seat`], `wsp-582`). A function and not a census read here
    /// for the reason on [`end_work`]; `None` finds no such seat.
    live: Option<fn(&str) -> bool>,
}

/// What the ending took away after the seat itself.
struct Leftovers {
    tree: Tree,
    /// The trees of the row's finished legs, taken on `leg_tree`'s rule.
    legs: Vec<Tree>,
    /// Build trees that were keyed on the workspace the seat took with it.
    builds: Vec<String>,
    /// A far seat's copy: what was cleared there and what was kept, with why.
    far: Option<crate::treecopy::Cleared>,
}

/// The tree and the build trees, once the seat has gone.
///
/// Passed into [`end_work`] as a closure rather than called from inside it, for
/// the reason `me` is passed in below: this is the half of the verb that needs
/// a git repository and a live backend under it, and a test of the *ordering* —
/// stop, release, then tidy — should not need either. It is also the half that
/// removes directories, and a unit test that reached the real one would be
/// running `git worktree remove` against whatever tree the test runner happens
/// to be standing in.
/// `keep` is `--keep-tree`, and it covers the *checkout* only. A build tree
/// keyed on a workspace that has gone has no owner left to keep it for, so
/// there is nothing for a flag to protect and no flag to remember.
fn swept_up(
    store: &Store,
    seat: &Seat,
    task: Option<&str>,
    workspace: Option<&str>,
    keep: bool,
) -> Leftovers {
    // `wsp-691`: the seat has ended, and what it left running in its row's
    // tree goes now, every live seat's processes kept.
    if let Some(task) = task {
        crate::ending::stop_in_tree(store, task, false, &format!("despawn of {}", seat.as_str()));
    }
    let cwd = std::env::current_dir().unwrap_or_default();
    let here = util::real(&cwd.display().to_string());
    // The seat this despawn has just closed is not somebody standing in the
    // tree. backend can go on listing a pane for a moment after `pane.close`
    // returns, and reading that back as an occupant is how a cleanup verb comes
    // to refuse on the pane it removed itself.
    //
    // Asked of every backend wsp can spawn onto (`compound-091`), not backend
    // alone: this used to read `backend::panes()` only, so a despawn ending a
    // `cpd-` seat never asked who else was standing in the tree and reported
    // "kept ~/…/compound-093 — backend did not say who is standing in it" for a
    // tree backend never had an opinion about in the first place.
    //
    // `cmd_checkout::who_is_standing` — `Occupied` asks the identical question
    // for `--sweep`/`--rm` (`compound-120`) and this used to be its own copy
    // of the same backend-then-compound merge.
    let seen: Result<Vec<(String, String)>, String> =
        cmd_checkout::who_is_standing().map(|rows| rows.into_iter().filter(|(id, _)| id != seat.as_str()).collect());
    let standing = |dir: &std::path::Path| -> Option<String> {
        let dir = util::real(&dir.display().to_string());
        if here.starts_with(&dir) {
            return Some("you are standing in it".into());
        }
        let rows = match &seen {
            Ok(rows) => rows,
            Err(why) => return Some(why.clone()),
        };
        rows.iter()
            .find(|(_, cwd)| util::real(cwd).starts_with(&dir))
            .map(|(id, _)| format!("{id} is standing in it"))
    };

    // A leg's seat is bound to the row it is a leg of, and the row's tree is
    // the next leg's: ending one leg never takes it. The run ends a finished
    // leg's seat on a tick while the legs after it have yet to start, and a
    // scout that committed nothing would read as a tree with nothing to keep.
    // A piece's seat is the same: a batch of one stands in the row's tree.
    let a_leg = task.is_some_and(|t| {
        store.find_task(t).is_some_and(|t| {
            crate::legs::legs(&t).iter().any(|l| l.pane.as_deref() == Some(seat.as_str()))
                || crate::pieces::record(&t).pieces.iter().any(|p| p.pane.as_deref() == Some(seat.as_str()))
        })
    });
    // A far row's copy goes first: what the agent made there comes home into
    // the seat's tree before that tree is judged below, and the far tree, the
    // far state, the copy record and the far trust entry go with it — or the
    // despawn says what stayed and why.
    let far = match task.filter(|_| !a_leg) {
        Some(t) => far_cleared(store, seat.as_str(), t, cmd_checkout::tree_of(cmd_checkout::candidates(store, &cwd, t), t)),
        None => None,
    };
    let tree = match task.filter(|_| !keep && !a_leg) {
        // A barrier check's tree is taken on its own rule (`wsp-289`): nothing
        // in it beyond `target/`, and its check no longer anybody's.
        Some(t) if crate::check_tree::named(store, t).is_some() => crate::check_tree::discard(store, t, &standing),
        Some(t) => {
            // What the seat started and left standing in its tree is read before
            // the tree goes and ended once it has: a vite or a compound-sup
            // session kept running there rewrote the tree after the removal and
            // left the next seat a half-made one (`wsp-498`).
            let dir = cmd_checkout::tree_of(cmd_checkout::candidates(store, &cwd, t), t);
            let discard = || cmd_checkout::discard(cmd_checkout::candidates(store, &cwd, t), t, &standing);
            match &dir {
                Some(dir) => {
                    let (tree, said) = take_tree(dir, &discard, &LiveTree, standing(dir).is_none());
                    for line in said {
                        crate::store::log_line(store, &format!("despawn {seat} ({t}): {line}"));
                    }
                    tree
                }
                None => discard(),
            }
        }
        // A seat holding nothing names no tree. There is no path from a seat to
        // a checkout except through the task, and guessing one from the pane's
        // cwd would remove a tree on the strength of where somebody stood.
        None => Tree::Absent,
    };

    // A build tree was released only once backend said its workspace had gone,
    // and backend's list never answers now: none is.
    let _ = workspace;
    let builds = Vec::new();
    // And the row's finished legs' trees (wsp-297): the row's own is taken on
    // its rule above, and these on theirs, which wants the leg's branch merged.
    let legs = match task.filter(|_| !keep) {
        Some(t) if crate::check_tree::named(store, t).is_none() => crate::leg_tree::discard(store, t, &standing),
        _ => Vec::new(),
    };
    Leftovers { tree, legs, builds, far }
}

/// What stands in a seat's tree, and the stop for it. The live answer is
/// nothing (wsp-057): a seat's processes are its group, which its manager ends
/// with the seat, and what escapes the group is reported and stopped by no
/// one, so wsp neither finds (`lsof`) nor signals a pid here. A test brings
/// its own (`wsp-085`).
trait InTree {
    /// The pids the seat started that stand in `dir`.
    fn left_in(&self, dir: &std::path::Path) -> Vec<u32>;
    /// `TERM`, then `KILL` for what is left: what was signalled, each way.
    fn end(&self, pids: &[u32]) -> (Vec<u32>, Vec<u32>);
}

struct LiveTree;

impl InTree for LiveTree {
    fn left_in(&self, _dir: &std::path::Path) -> Vec<u32> {
        Vec::new()
    }
    fn end(&self, _pids: &[u32]) -> (Vec<u32>, Vec<u32>) {
        (Vec::new(), Vec::new())
    }
}

/// A seat's own tree taken away: **what the seat left running in it stopped
/// first**, then the tree discarded, then anything that wrote in it during the
/// removal stopped and its remnant removed — or the tree kept, with the pid
/// that still holds it named. Returns the tree and the lines for `cycle.log`.
///
/// **Stopped before, not only after** (`wsp-085`). `wsp-498` ended what stood
/// in a tree only once the tree read `Removed`, so a process still writing in
/// it — the case the run's "Directory not empty — the tree is in use: a
/// process still writes in it" names — was never stopped, and that refusal
/// named no pid. Its writes are also what made a tree read as uncommitted
/// work and be kept. `nobody_else` is that no other seat stands in the tree:
/// what runs in a tree somebody is still using is theirs, and is not touched.
///
/// [`cmd_checkout::remove`] reports nothing of a removal that half failed, so
/// a `Removed` tree whose directory is still there is the failure, read here.
/// A remnant with a `.git` in it is left: that is a tree again, and possibly
/// the next seat's.
fn take_tree(dir: &std::path::Path, discard: &dyn Fn() -> Tree, inside: &dyn InTree, nobody_else: bool) -> (Tree, Vec<String>) {
    let list = |v: &[u32]| v.iter().map(u32::to_string).collect::<Vec<_>>().join(" ");
    let signalled = |(term, kill): (Vec<u32>, Vec<u32>)| match kill.is_empty() {
        true => format!("TERM {}", list(&term)),
        false => format!("TERM {}, KILL {}", list(&term), list(&kill)),
    };
    let mut said = Vec::new();
    let path = util::contract(dir);
    if nobody_else {
        let left = inside.left_in(dir);
        if !left.is_empty() {
            said.push(format!("stopped what still ran in its tree {path} before removing it: {}", signalled(inside.end(&left))));
        }
    }
    let tree = discard();
    let Tree::Removed { path, .. } = &tree else { return (tree, said) };
    if !dir.exists() {
        return (tree, said);
    }
    let late = inside.left_in(dir);
    if !late.is_empty() && nobody_else {
        said.push(format!("ended what wrote in the tree {path} during its removal: {}", signalled(inside.end(&late))));
    }
    let err = match dir.join(".git").exists() {
        true => Some("it is a tree again (it has a .git)".to_string()),
        false => std::fs::remove_dir_all(dir).err().map(|e| e.to_string()).filter(|_| dir.exists()),
    };
    let Some(err) = err else { return (tree, said) };
    let holds = inside.left_in(dir);
    let why = match holds.is_empty() {
        true => format!("could not be removed: {err}"),
        false => format!("could not be removed: {err} — pid {} still writes in it", list(&holds)),
    };
    said.push(format!("kept {path}: {why}"));
    (Tree::Kept { path: path.clone(), why }, said)
}

/// A far row's copy, ended with its seat (`docs/remote-agents.md` section 3):
/// [`crate::treecopy::Copy::clear`] on the machine the row was copied to, with
/// the far trust entry removed in the same ending. `None` for a row that was
/// never copied, which is every local one.
fn far_cleared(store: &Store, _seat: &str, row: &str, tree: Option<std::path::PathBuf>) -> Option<crate::treecopy::Cleared> {
    let rec = crate::treecopy::record_of(store, row)?;
    let m = store.machines().into_iter().find(|m| m.ssh == rec.host);
    let Some(m) = m else {
        return Some(crate::treecopy::Cleared {
            done: Vec::new(),
            kept: vec![format!("kept {} and the copy record — no machine of ours is `{}` any more", rec.far_tree, rec.host)],
        });
    };
    let remote = crate::treecopy::Remote::of_machine(store, &m, &m.exec_dir);
    let Some(tree) = tree else {
        return Some(crate::treecopy::Cleared {
            done: Vec::new(),
            kept: vec![format!("kept {}:{} and the copy record — the seat's tree for {row} is not there to copy back into", rec.host, rec.far_tree)],
        });
    };
    let after = crate::far::trust_command(&m, "remove", &remote.tree_of(row));
    crate::treecopy::Copy::new(store, remote, row, &tree).clear(&after)
}

/// Which seat a despawn is about: the one named, or the one holding the task.
///
/// A task resolves through its *binding*, which is the only record that names a
/// seat — a claim names a workspace, and the port cannot turn one into a seat
/// (`place::Seated` does not say where a seat is). So a task whose binding has
/// been lost, which is what a backend restart leaves behind, is refused with the
/// command that rebuilds it rather than a guess: `wsp reconcile` binds a claim
/// back to a pane by label, and despawn works again afterwards.
fn seat_of(store: &Store, args: &Args, index: &Index, live: Option<fn(&str) -> bool>) -> Result<(Seat, Option<String>), String> {
    let task_of = |seat: &str| {
        store
            .bindings()
            .get(seat)
            .and_then(|b| b.get("task_id"))
            .and_then(|t| t.as_str())
            .map(String::from)
    };
    if let Some(given) = args.get("pane").or_else(|| args.get("seat")) {
        let task = task_of(&given);
        return Ok((Seat::new(given), task));
    }
    if args.rest.is_empty() {
        return Err("usage: wsp despawn <task> | wsp despawn --pane <seat>".into());
    }
    let work = resolve(store, args, index)?;
    let Some(task) = work.task else {
        return Err("despawn ends the agent on a task — a project is not a seat".into());
    };
    match store.panes_for_task(&task).first() {
        Some(seat) => Ok((Seat::new(seat.clone()), Some(task))),
        None => {
            // A row that was closed with its seat still up (`wsp-582`): the claim
            // and the binding went with `wsp done`, and the seat is named only
            // by the row's last `worked` record.
            let last = closed_row_seat(store, &task);
            if let Some(seat) = last.clone().filter(|s| live.is_some_and(|f| f(s))) {
                return Ok((Seat::new(seat), Some(task)));
            }
            Err(match (store.claims().contains_key(&task), store.task(&task).is_some_and(|t| t.status() == crate::model::Status::Done)) {
                // The claim outlived the pane it was made in, which is what a backend
                // restart does. Nothing here can say which seat holds it.
                (true, _) => format!(
                    "{task} is claimed but no seat is bound to it — `wsp reconcile` to bind it again, \
                     or `wsp release --pane <seat>` if the agent is already gone"
                ),
                (false, true) => match last {
                    Some(seat) => format!(
                        "{task} is done and was last worked in {seat}, which wsp cannot find standing — \
                         nothing was ended, so it is NOT despawned. If that seat is still up, \
                         `wsp despawn --pane {seat}` ends it by name"
                    ),
                    None => format!(
                        "{task} is done and wsp has no record of the seat that worked it — nothing was ended. \
                         If an agent is still up on it, `wsp wip` lists the seats and \
                         `wsp despawn --pane <seat>` ends one by name"
                    ),
                },
                (false, false) => format!("nothing is working {task}"),
            })
        }
    }
}

/// The seat a closed row was last worked in, off its `worked` record, when the
/// row is `done` and nothing holds that seat now (`wsp-582`).
fn closed_row_seat(store: &Store, task: &str) -> Option<String> {
    let t = store.task(task)?;
    if t.status() != crate::model::Status::Done || store.claims().contains_key(task) {
        return None;
    }
    let seat = store.worked().get(task)?.get("workspace_id")?.as_str()?.to_string();
    (!seat.is_empty() && !store.bindings().contains_key(&seat)).then_some(seat)
}

/// Whether `seat` is still standing: a far seat is taken to be (its stop is
/// the question, and a seat already gone says so), a local one is looked for
/// in the backends' census.
pub fn seat_is_live(seat: &str) -> bool {
    cmd_agent::locate_seat(&crate::place::local_backends(), seat).is_some()
}

/// What a despawn refuses for who is asking, in one body for the plain verb
/// and `--lost` (`wsp-1147`). `Ok` carries the `cycle.log` line to write once
/// the ending has happened; `Err` the exit code, the refusal already said.
fn gate_caller(store: &Store, args: &Args, me: Caller, seat: &Seat, task: Option<&str>) -> Result<String, i32> {
    let p = Paint::new();
    // Who is asking decides how far this reaches (`wsp-473`): the primary seat
    // any seat, with a why and not mid-turn; a governor the seats of rows on
    // its own list. A caller in no seat is as free as ever.
    let line = crate::cmd_role::gate_despawn(store, args, (me.pane, me.governs, me.bound), seat.as_str(), task.as_deref())?;

    // Ending the seat you are standing in kills this process partway through,
    // which is the one case where stopping first cannot work: there would be
    // nobody left to release the claim. Refused rather than reordered, because
    // an agent that wants to put its work down has a verb for that already, and
    // a loop that has resolved its own seat by accident wants to be told.
    if me.pane == Some(seat.as_str()) {
        eprintln!("wsp: {seat} is this pane — `wsp release`, then leave");
        return Err(2);
    }

    // Not yours, and not yet. Since `wsp-128` the successor is never told to
    // end its predecessor — `rotate` arranges that from the predecessor's own
    // side — but an agent can still arrive here on its own initiative, and the
    // window this guards is unchanged. `rotate` seats you, confirms your first
    // turn, and only then moves the slot — and `confirm_turn` returns when the
    // turn *starts*, so your first turn and its `take` are running at the same
    // time. Ending the predecessor inside that window kills
    // the pane on its way to `take`: the slot never moves, the predecessor is
    // gone, and you are left holding a record naming a pane that no longer
    // exists. **A vacancy produced by the one verb built to prevent one.**
    //
    // A guard rather than a sentence in the brief, which is the whole argument
    // of `core-050`: a step that depends on an agent following prose is a step
    // that half-succeeds. The brief does say to wait; this is what happens when
    // an agent acts on its session-start text without re-reading.
    //
    // Not behind `--force`, and that is deliberate. The seat guard below offers
    // force because what it protects is a thread somebody may knowingly spend;
    // forcing *this* one destroys the rotation in progress, and the message an
    // agent reads here must not name the door that does the damage. It cannot
    // wedge: the slot moving clears it, and where `rotate` could not move the
    // slot itself it already prints the manual `wsp govern <scope> --take` that does.
    let incoming = cmd_govern::incoming(&store.handovers(), me.pane);
    if cmd_govern::rotation_pending(me.governs, incoming.as_ref()) {
        // Only the pane the record actually names. A successor mid-rotation may
        // still have ordinary agents of its own to end.
        if let Some((scope, from)) = incoming.filter(|(_, from)| from == seat.as_str()) {
            eprintln!("{} {seat} is still the {scope} seat — the rotation has not landed", p.yellow("✗"));
            eprintln!("  {}", p.dim("it is running `wsp govern --rotate`, which moves the slot to you once your first turn is confirmed"));
            eprintln!("  {}", p.dim(&format!("and then ends {from} itself - it is not yours to end")));
            return Err(1);
        }
    }

    Ok(line)
}

/// A governing pane is the one agent that cannot be restarted. Everything else
/// is replaceable — despawn and respawn is the ordinary way to clear a stuck
/// agent — but a seat's whole value is the thread it has been holding all
/// session, and there is no verb that puts that back. So the plain verb and
/// `--lost` (`wsp-1149`) both want `--force` for it.
///
/// A guard on this verb rather than a gate in front of the agents: nothing
/// under a seat waits on it, and this refusal costs only whoever pointed
/// despawn at the seat. Fail-open by construction — the record names the pane
/// the seat started in, so a seat whose agent has already been replaced stops
/// matching and this says nothing.
///
/// `Ok` carries what the seat is the custodian of, if anything; `Err` the exit
/// code, the refusal already said. `again` and `act` are the caller's own
/// flags and word for the way past it.
fn gate_slot(store: &Store, args: &Args, seat: &Seat, again: &str, act: &str) -> Result<Vec<String>, i32> {
    let p = Paint::new();
    let held: Vec<String> = store
        .governors()
        .iter()
        .filter(|(_, rec)| rec.get("pane").and_then(|x| x.as_str()) == Some(seat.as_str()))
        .map(|(proj, _)| proj.clone())
        .collect();
    if !args.has("force") && !held.is_empty() {
        eprintln!("{} {seat} is the seat for {}", p.yellow("✗"), held.join(" "));
        eprintln!("  {}", p.dim("the thread it is holding does not come back — `wsp govern --clear` there first"));
        eprintln!("  {}", p.dim(&format!("wsp despawn --pane {seat} {again}   to {act} it anyway")));
        return Err(1);
    }
    Ok(held)
}

/// The `--why` a despawn was given. Read for every caller, and not only the
/// ones the gate asks: `wsp done` passes one from outside any seat too, and a
/// reason nothing read is reported as a flag `despawn` does not have
/// (`wsp-930`). A bare `--why` is no reason.
fn reason_given(args: &Args) -> Option<String> {
    args.get("why").map(|w| util::fold(&w)).filter(|w| !w.is_empty() && w != "true")
}

/// What a seat's ending lets go of besides its claim and its tree: one body for
/// the plain verb and `--lost` (`wsp-1154`), run once the release has happened.
/// `task` is the row the seat was on, `own_task` that row when the claim was not
/// another seat's, `held` the scopes it governed, `lost` which verb the row's
/// log names. Returns the subject of the barrier check the seat ran.
fn forget_seat(
    store: &Store,
    seat: &Seat,
    task: Option<&str>,
    own_task: Option<&str>,
    held: &[String],
    why: Option<&str>,
    lost: bool,
) -> Option<String> {
    // The seat's agent record gets its end, and the pass stops saying anything
    // about the seat or its row (`wsp-649`) — what a despawn leaves behind is
    // exactly what a governor was being woken about.
    store.end_agents_in(seat.as_str());
    crate::attention::seat_gone(store, task, Some(seat.as_str()));

    // The reason, on the log of the row the seat was on. A verifier's seat
    // holds no claim, so its row is the member it read.
    if let Some(why) = why {
        let row = task.map(str::to_string).or_else(|| crate::verification::seats(&store.tasks()).get(seat.as_str()).cloned());
        if let Some(mut t) = row.and_then(|id| store.task(&id)) {
            let verb = if lost { "lost" } else { "ended" };
            let _ = crate::log::note(store, &mut t, &format!("{verb} {seat}: {why}"));
        }
    }

    // A seat ended after its row closed: the row's log names it (`wsp-582`).
    if let Some(mut t) = task.and_then(|id| store.task(id)).filter(|t| t.status() == crate::model::Status::Done) {
        let said = match lost {
            true => format!("lost {seat}, which still held the row after it closed"),
            false => format!("ended {seat}, which was still running after the row closed"),
        };
        let _ = crate::log::note(store, &mut t, &said);
    }

    // An inherited ending is consumed by being done. A rotation leaves a record
    // telling the successor to end exactly this pane; once it has — or once the
    // pane was already gone, which is the same fact to this verb — the record
    // has said its whole say, and leaving it would make every later brief of
    // that pane's successor order an ending that already happened.
    for (scope, rec) in store.handovers() {
        if rec.get("from").and_then(|v| v.as_str()) == Some(seat.as_str()) {
            store.clear_handover(&scope);
        }
    }

    // The brief this seat was started with, if it had one. Removed here because
    // this is the verb that ends a seat, and a brief left behind is a stale
    // answer sitting on disk waiting to be handed to whoever is spawned onto
    // the task next — the file is named for the subject, so the next spawn
    // would read it before writing its own only if the write failed, which is
    // exactly the case where a stale one is worst.
    //
    // Best effort and silent. There is nothing a person does about it, an
    // absent file is the ordinary answer for every kind that never had one, and
    // a line here would be printed on every despawn in the fleet for the
    // benefit of none.
    for subject in own_task.into_iter().chain(held.iter().map(String::as_str)) {
        let _ = std::fs::remove_file(brief_path(store, subject));
    }
    // A verifier's, named after the member it verified (`wsp-188`): the seat
    // holds no task, so the line above never names it.
    if let Some(member) = crate::verification::seats(&store.tasks()).get(seat.as_str()) {
        let _ = std::fs::remove_file(brief_path(store, &format!("{member}-verify")));
    }
    // A leg's, named for the row and the leg: it holds no claim, so the seat's
    // entry on the row is what names it.
    for t in store.tasks() {
        if let Some(leg) = crate::legs::legs(&t).into_iter().find(|l| l.pane.as_deref() == Some(seat.as_str())) {
            let _ = std::fs::remove_file(brief_path(store, &format!("{}-{}", t.id, leg.name)));
        }
        if let Some(p) = crate::pieces::record(&t).pieces.into_iter().find(|p| p.pane.as_deref() == Some(seat.as_str())) {
            let _ = std::fs::remove_file(brief_path(store, &format!("{}-{}", t.id, p.n)));
        }
    }
    // A barrier check's (`wsp-230`): no task either, so its brief and its tree
    // are named for the check — and its entry on the group says it was ended,
    // however this despawn came to be run.
    let check = crate::barrier::seat_of(store, seat.as_str()).map(|(l, at)| crate::barrier::subject(&l, at));
    if let Some(subject) = &check {
        let _ = std::fs::remove_file(brief_path(store, subject));
        crate::barrier::mark_ended(store, seat.as_str(), true);
    }
    check
}

/// `me` is which seat this process is standing in, passed in rather than read
/// here: the refusal below is the one behaviour of this verb that depends on the
/// environment, and a test that had to export `WSP_BACKEND_PANE_ID` to reach it would
/// be changing a process-wide variable every other test can see — which is a
/// flake somebody else's test pays for. It has already happened once in this
/// tree, to `cmd_install`'s lock test, from the first draft of these tests.
fn end_work(
    place: &dyn Place,
    store: &Store,
    args: &Args,
    me: Caller,
    tidy: &dyn Fn(&Seat, Option<&str>, Option<&str>) -> Leftovers,
) -> i32 {
    let p = Paint::new();
    let index = Index::new(store.projects());
    let (seat, task) = match seat_of(store, args, &index, me.live) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("wsp: {e}");
            return 2;
        }
    };

    let why = reason_given(args);

    let line = match gate_caller(store, args, me, &seat, task.as_deref()) {
        Ok(line) => line,
        Err(code) => return code,
    };

    let held = match gate_slot(store, args, &seat, "--force", "end") {
        Ok(held) => held,
        Err(code) => return code,
    };

    // Asked before the seat is closed, because after it there is nothing left
    // to ask: the workspace is the id a build tree is keyed on, and a pane that
    // has gone cannot say which one it was in. backend's room by name and not
    // the target's: the tidy below releases a build tree only once backend says
    // the workspace has gone, which is a question about backend's rooms alone.
    let workspace: Option<String> = None;

    // Which backend actually holds this seat, asked rather than guessed
    // (`compound-091`'s fold, over `local_backends()`, same as `wsp tell` and
    // `wsp answer`). `place` is a flag-selected default — backend unless told
    // otherwise — and a `cpd-` seat is never backend's, so ending one with no
    // `--compound` used to fail with "no socket at backend.sock" although the
    // seat id said exactly which backend it was on. Falling back to `place`
    // when nobody claims the seat keeps `--headless` working, since a
    // supervisor is not in `local_backends()`, and keeps the existing
    // "already gone" reading for a backend seat this census can no longer see.
    let backends = crate::place::local_backends();
    // A manager-hosted `place` is the one that stops it: `locate_seat`'s
    // backends end seats in this process.
    let target: &dyn Place = match crate::cmd_agent::locate_seat(&backends, seat.as_str()) {
        Some((found, _)) if !place.hosted() => found.as_ref(),
        _ => place,
    };

    let mut ended_pids: Vec<u32> = Vec::new();
    let closed = match target.end(&seat) {
        Ok(pids) => {
            ended_pids = pids;
            true
        }
        // Already gone. The first half of the verb is done, however it happened;
        // its record says so, so `wip` stops drawing it and the daemon's sweep
        // forgets it (wsp-094) — a seat a restart left had nothing else to end.
        Err(Refusal::NoSeat(_)) => {
            store.end_spawned(seat.as_str(), util::epoch_secs());
            false
        }
        Err(e) => {
            eprintln!("wsp: {seat} is still standing, so nothing was released: {e}");
            return 1;
        }
    };
    // The seat has ended, and only now is it said to have: every refusal and a
    // failed stop have returned above (`wsp-1144`).
    crate::store::log_line(store, &line);

    // The claim, through the one implementation of ending one. `release` writes
    // the `worked` record, the line in the task's log and the commit; a second
    // copy of that here would be a second contract.
    //
    // **Unless the claim is another seat's** (`wsp-603`): a member started twice
    // in one tree has two seats on one row, and ending the one without the claim
    // puts down only itself. Read before the release, which clears the binding.
    let claim_is = store
        .bindings()
        .get(seat.as_str())
        .and_then(|b| b.get("task_id"))
        .and_then(|t| t.as_str())
        .and_then(|t| cmd_agent::claim_elsewhere(store, t, seat.as_str()));
    let (released, ended) = cmd_agent::release_pane(store, seat.as_str());
    // A seat with no binding — a verifier, a leg, a barrier check, a governor —
    // is let go of with nothing for `release_pane` to clear, so what it asked
    // is closed here as well (`wsp-308`). For a bound seat this is a second
    // look that finds nothing.
    crate::lapse::seat_ended(store, seat.as_str());
    // What the binding said, unless the release found something else there —
    // which it will not, and if it ever does, the release is the later reading.
    let task = ended.or(task);
    // The row's own tree and brief are the claim holder's, and stay when it is.
    let own_task = task.clone().filter(|_| claim_is.is_none());
    let check = forget_seat(store, &seat, task.as_deref(), own_task.as_deref(), &held, why.as_deref(), false);

    // A governor's (or the primary seat's) despawn of a member is "free the seat
    // so the run reseats", and this is the word the run reads for it
    // (`wsp-524`). Only a row at `doing`, which is the one the run reseats.
    if me.governs.is_some() && claim_is.is_none() {
        if let Some(mut t) = task.as_deref().and_then(|id| store.task(id)) {
            if t.status() == crate::model::Status::Doing {
                let _ = crate::log::note(store, &mut t, crate::cycle::RESEAT_ASKED);
            }
        }
    }

    // Last, and only now: the tree is the one step a person can still do by
    // hand afterwards, so it must not be the step that stops the claim being
    // released. Everything before this line is what `despawn` has always done.
    let Leftovers { tree, legs, builds, far } = tidy(&seat, own_task.as_deref().or(check.as_deref()), workspace.as_deref());

    if args.json() {
        println!(
            "{}",
            json!({
                "seat": seat.as_str(),
                "closed": closed,
                "ended_pids": target.hosted().then_some(&ended_pids),
                "task": task,
                "released": released,
                "tree": match &tree {
                    Tree::Absent => serde_json::Value::Null,
                    Tree::Removed { path, kept } =>
                        json!({ "removed": true, "path": path, "branch_kept": kept.is_some(), "branch": kept }),
                    Tree::Kept { path, why } =>
                        json!({ "removed": false, "path": path, "why": why }),
                },
                "legs": legs.iter().map(|t| match t {
                    Tree::Absent => serde_json::Value::Null,
                    Tree::Removed { path, kept } => json!({ "removed": true, "path": path, "branch": kept }),
                    Tree::Kept { path, why } => json!({ "removed": false, "path": path, "why": why }),
                }).collect::<Vec<_>>(),
                "builds": builds,
                "far": far.as_ref().map(|f| json!({ "done": f.done, "kept": f.kept })),
            })
        );
    } else {
        println!("  {}", p.dim(&match closed {
            true => format!("ended {seat}"),
            false => format!("{seat} was already gone"),
        }));
        // The manager's own account of what it ended, where it is the host.
        if closed && target.hosted() && !ended_pids.is_empty() {
            let list = ended_pids.iter().map(u32::to_string).collect::<Vec<_>>().join(" ");
            println!("  {}", p.dim(&format!("the manager ended pids {list}")));
        }
        match (&task, released) {
            (Some(t), _) if claim_is.is_some() => println!(
                "  {}",
                p.dim(&format!("{t} stays claimed: {} holds it", claim_is.as_ref().map_or("", |(_, h)| h.as_str()))),
            ),
            (Some(t), true) => println!("  {}", p.dim(&format!("released {t}"))),
            (Some(t), false) => println!("  {}", p.dim(&format!("{t} was not bound to it"))),
            (None, _) => println!("  {}", p.dim("it was holding nothing")),
        }
        match &tree {
            // Nothing at all, rather than "no tree": the common ending has no
            // checkout in it and a line saying so on every despawn is a line
            // every reader learns to skip, including on the despawns where the
            // next two matter.
            Tree::Absent => {}
            Tree::Removed { path, kept } => {
                println!("  {}", p.dim(&format!("removed {path}")));
                // The branch as the tree named it, not as the task is named
                // now: a renumbered task's work is on a branch of the old id,
                // and this line is the only thing that says where it went.
                if let Some(branch) = kept {
                    println!("  {}", p.yellow(&format!("branch {branch} kept — it has commits the trunk has not")));
                }
            }
            // Not dim. This is the one line here that is somebody's to act on,
            // and the leak this verb exists to stop is exactly a cleanup step
            // that reported success it had not achieved.
            Tree::Kept { path, why } => println!("  {}", p.yellow(&format!("kept {path} — {why}"))),
        }
        for t in &legs {
            match t {
                Tree::Absent => {}
                Tree::Removed { path, .. } => println!("  {}", p.dim(&format!("removed leg tree {path}"))),
                Tree::Kept { path, why } => println!("  {}", p.yellow(&format!("kept leg tree {path} — {why}"))),
            }
        }
        if !builds.is_empty() {
            println!("  {}", p.dim(&format!("removed {} build tree(s) keyed on the workspace", builds.len())));
        }
        for f in far.iter() {
            for d in &f.done {
                println!("  {}", p.dim(d));
            }
            for k in &f.kept {
                println!("  {}", p.yellow(k));
            }
        }
    }
    0
}

/// `wsp claim <task> --pane <pane>`, called rather than shelled out to.
pub fn cmd_agent_claim(store: &Store, task: &str, flags: &[(&str, &str)]) -> i32 {
    crate::cmd_agent::claim(store, &Args::synth("claim", &[task], flags))
}

/// The verbs this module answers to, each with the help it carries. `main` and
/// the help text are assembled from these; nothing in `main.rs` names them.
pub const VERBS: &[crate::verbs::Verb] = &[
    crate::verbs::Verb {
        names: &["spawn"],
        run: spawn,
        help: &[
            crate::verbs::Help {
                section: crate::verbs::Section::Agents,
                order: 270,
                text: r##"  wsp spawn <id> [-p proj] [--agent [--kind claude]] [--on <machine>]
                 [--model <m>] [--effort <e>] [--subagents]
                                    open a workspace on it and claim it there;
                                    in a compound session by default, or
                                    --headless in a supervisor with no terminal
                                    at all. --agent starts an agent in it too. --focus
                                    to go there, --on to run it on another
                                    machine, --full to start it with sub-agents,
                                    workflows and the MCP servers it is
                                    otherwise spawned without.
                                    -p beside an id says where that work sits
                                    rather than replacing it, and the two may
                                    not disagree
                                    --subagents keeps just the Agent tool, for
                                    exploration-heavy work whose searching would
                                    otherwise pile up in the session's own
                                    context; --model fable|opus|sonnet|haiku,
                                    any with [1m], and --effort
                                    low|medium|high|xhigh|max say what tier to
                                    start it at; say neither and it starts on
                                    your settings file, as before.
                                    haiku opens in manual mode, so it is refused
                                    unless --focus says you will be at the pane
                                    --verify is a run's verifier on a member: no
                                    claim, the seat written on its open pass
                                    --leg <name> is one leg of a row run as legs:
                                    no claim either, the seat written on the
                                    leg's entry and the pane bound to the row,
                                    at the leg's own tier (sonnet unless it
                                    says why)
                                    --piece <n> is one piece of a row with
                                    pieces (docs/pieces.md): no claim, the seat
                                    on the piece's entry and the pane bound to
                                    the row, the lowest open batch only, at the
                                    entry's tier"##,
            },
            crate::verbs::Help {
                section: crate::verbs::Section::Agents,
                order: 280,
                text: r##"  wsp spawn <list> --agent --check N  a run's barrier check on group N: no row
                                    and no claim, the seat written on the
                                    group's open check, the order the barrier's"##,
            },
            crate::verbs::Help {
                section: crate::verbs::Section::Agents,
                order: 410,
                text: r##"  wsp spawn -p <proj> --govern      fill an empty seat directly: a workspace on
                                    the project, an agent in it, the seat taken,
                                    and a custodial work order rather than a
                                    claim. For handover, use --rotate above"##,
            },
            crate::verbs::Help {
                section: crate::verbs::Section::Agents,
                order: 420,
                text: r##"  wsp spawn --primary               the primary interface: one standing seat that
                                    is no project's, where the person talks to
                                    the fleet. Seats an agent on the compound
                                    backend if nobody holds it — else names who
                                    does and seats nothing. Holds no claim, is
                                    outside the cap, and is never refilled by
                                    the daemon. Stands in wsp's root; --cwd
                                    elsewhere. `wsp govern primary` says who
                                    holds it, --tell speaks to it"##,
            },
        ],
    },
    crate::verbs::Verb {
        names: &["despawn"],
        run: despawn,
        help: &[
            crate::verbs::Help {
                section: crate::verbs::Section::Agents,
                order: 290,
                text: r##"  wsp despawn <id> | --pane <seat>  the other end of it, and the whole ending:
                                    end the agent, release the claim, remove the
                                    worktree. A seat that will not close keeps
                                    its claim; a tree with uncommitted work in it,
                                    or with somebody in it, is kept and said so.
                                    --keep-tree leaves the checkout alone;
                                    --why "…" is written on the row's log"##,
            },
            crate::verbs::Help {
                section: crate::verbs::Section::Agents,
                order: 300,
                text: r##"  wsp despawn <id> --lost           the seat is on a machine that is not coming
                                    back: release the claim, the row to todo,
                                    keep the worktree on the seat. A far seat
                                    only; a local one is refused"##,
            },
        ],
    },
];

// The real `Seats` — the port's implementation lives with the seats it reads and acts on (`wsp-406`).
/// The real reading, over the backends on this machine — with opencode's own
/// database overruling a screen that has stopped repainting. `wsp-160`.
///
/// **A backend that is not running here is not asked** (`wsp-148`, live on
/// 2026-10-06). backend is out of the picture (Ed, 2026-10-06), and while the
/// fleet still asked it, its `Unreachable` with no server was read as "cannot
/// say" — so every dead governor seat was `Unreadable` for as long as backend
/// stayed down, which is always now, and the reconciler refilled none of them:
/// compound, jolt-app and wsp. backend owns its panes, so no server here means no
/// backend pane here to be in, and a seat recorded on one is a seat compound has
/// no record of: nobody is in it, and a reseat fills it on compound. Only a
/// bare id — one qualified `@machine` is that machine's backend's to answer.
///
/// [`crate::backend::available_now`] rather than the cached answer, because the
/// daemon lives for days: a cache latched `false` would go on skipping backend
/// after it came back, and skipping is the direction that seats a successor
/// beside a live pane. One connect, once a minute, per seat asked about.
///
/// **The overrule is here and not in [`place_compound::Compound::detected_state`]**,
/// and the argument is the cost: that function is called from `survey`, from
/// `wsp wip`, and from a panel four times a second, and the overrule shells to
/// `opencode db`. A reader that fires it on every call would run a process per
/// opencode seat per panel frame. The reconciler runs it once a minute, on the
/// seats it is already asking about, and can say in `cycle.log` that it did —
/// which is what `wsp-160` asks for ("log the repair beside it") and what a
/// function returning a [`State`] has nowhere to put.
pub struct Fleet;

impl crate::cycle::Seats for Fleet {
    /// **The store is not a parameter**, and that is the one thing here worth
    /// stating: this overrule logs, and logging means naming the store whose
    /// `cycle.log` the line goes in. [`Seats::state`] carries only the seat, so
    /// there is no [`log_line`] to call here. The overrule's own line is therefore said by
    /// [`crate::repair`], which has the store and says it once per pass anyway.
    fn state(&self, seat: &str) -> Option<State> {
        let seat_id = Seat::new(seat);
        let compound = crate::place_compound::Compound::new();
        let raw = Fleet::here(seat).find_map(|b| b.state(&seat_id).ok())?;
        Some(self.overrule_frozen_opencode(&compound, seat, raw))
    }

    /// **`false` the moment any backend asked answers with anything but
    /// [`crate::place::Refusal::NoSeat`]**, which is the whole of it: a fan-out
    /// that ends in `NoSeat` on every backend is a fact about the seat, and one
    /// that ends in an error on any backend is a fact about a machine.
    ///
    /// **Two calls where [`Fleet::state`] makes one, and not an optimisation to
    /// make later.** This runs once a minute, on the one seat the reconciler is
    /// asking about, and only on the passes where `state` answered `None` — so
    /// the cost is a second look on a seat that is already unreadable, and the
    /// saving would be to fold two different questions into one answer, which is
    /// what [`Seats::state`]'s `None` was.
    fn absent(&self, seat: &str) -> bool {
        let seat_id = Seat::new(seat);
        // `wsp-344`: no backend asked is nobody saying anything, not every
        // backend saying "not mine" — and a claim is released on this answer.
        let mut asked = false;
        let none_has_it = Fleet::here(seat).all(|b| {
            asked = true;
            matches!(b.state(&seat_id), Err(crate::place::Refusal::NoSeat(_)))
        });
        asked && none_has_it
    }

    fn pids(&self, seat: &str) -> Option<Vec<u32>> {
        let seat_id = Seat::new(seat);
        Fleet::here(seat).find_map(|b| b.pids(&seat_id))
    }

    fn release_gone(&self, store: &Store, row: &str, seat: &str, why: &str) -> bool {
        release_gone(store, row, seat, why);
        true
    }

    fn typed(&self, seat: &str) -> Option<bool> {
        let seat_id = Seat::new(seat);
        Fleet::here(seat).find_map(|b| b.typed(&seat_id))
    }

    fn shells(&self, seats: &[&str]) -> crate::waiting::Shells {
        crate::waiting::Shells::read(seats.iter().copied(), &crate::stuck::waits_on_itself_line)
    }

    fn child(&self, seat: &str) -> Option<String> {
        crate::waiting::child_of(seat, &crate::stuck::waits_on_itself_line)
    }

    fn screen(&self, seat: &str) -> Option<String> {
        let compound = crate::place_compound::Compound::new();
        let seat_id = Seat::new(seat);
        if compound.socket_of(&seat_id).is_some() {
            compound.read_screen(&seat_id).ok()
        } else {
            crate::cmd_agent::read_pane_text(seat)
        }
    }

    fn turn_end(&self, seat: &str) -> Option<crate::waiting::TurnEnd> {
        let seat_id = Seat::new(seat);
        let stop = Fleet::here(seat).find_map(|b| b.stopped(&seat_id))?;
        let (words, denied) = stop
            .transcript
            .as_deref()
            .and_then(|p| crate::waiting::read_last_turn(std::path::Path::new(p)))
            .unwrap_or_default();
        Some(crate::waiting::TurnEnd { at: stop.at, words, denied })
    }

    /// Pressed by the backend that holds the seat, and no other: a press is a
    /// keystroke, and every backend that is not this seat's answers `NoSeat`.
    ///
    /// Not under `WSP_ORDERS=store` (wsp-126): an order's retries are the
    /// orders machine's and the delivery worker's, so nothing is pressed.
    fn press(&self, seat: &str) -> bool {
        if crate::orders::mode() == crate::orders::Mode::Store {
            return false;
        }
        let seat_id = Seat::new(seat);
        Fleet::here(seat).find(|b| b.state(&seat_id).is_ok()).is_some_and(|b| b.nudge(&seat_id).is_ok())
    }

    /// Not under `WSP_ORDERS=store`, for [`Self::press`]'s reason: nothing
    /// answers for it, and an order sent again is the worker's.
    fn resend(&self, seat: &str, text: &str) -> Option<crate::place::Result<crate::place::Delivery>> {
        if crate::orders::mode() == crate::orders::Mode::Store {
            return None;
        }
        crate::cmd_message::type_at(seat, text)
    }

    fn rotate(&self, store: &Store, scope: &str) -> i32 {
        rotate_on_behalf(store, scope)
    }

    fn reorder_agent(&self, store: &Store) -> Option<String> {
        crate::personal_agent::reorder_now(store, self)
    }

    fn fold_typed(&self, store: &Store, scope: &str) -> usize {
        crate::wake::fold_what_was_typed(store, scope)
    }

    fn opencode_finished_at(&self, session: &str) -> Option<i64> {
        crate::agent_commands::opencode_finished_at(session)
    }

    fn occupant(&self, store: &Store, seat: &crate::governors::Seat) -> Option<String> {
        let backends = crate::place::local_backends();
        cmd_govern::occupant(store, &backends, seat).map(|(_, found)| found.seat.as_str().to_string())
    }

    fn answering_scope(&self, store: &Store, task: &crate::model::Task) -> Option<String> {
        cmd_govern::answering_seat(store, task).map(|s| s.scope)
    }

    fn notice(&self, store: &Store, task: &str, text: &str) -> bool {
        cmd_agent::notice(store, task, text).is_some()
    }

    fn say(&self, store: &Store, scope: &str, text: &str, record: Option<&str>) -> crate::cycle::Report {
        crate::wake::say(store, scope, text, record)
    }

    fn messages_held(&self, store: &Store, scope: &str) -> Vec<(u64, i64, String)> {
        crate::wake::messages_held(store, scope)
    }

    fn settle_held(&self, store: &Store, scope: &str, seqs: &[u64]) {
        crate::wake::settle_held(store, scope, seqs)
    }

    fn owed_to(&self, store: &Store, scope: &str) -> usize {
        crate::wake::owed_to(store, scope)
    }

    fn scopes_owed(&self, store: &Store) -> Vec<(String, usize)> {
        crate::wake::scopes_owed(store)
    }

    fn answering_seat(&self, store: &Store, task: &crate::model::Task) -> Option<crate::governors::Seat> {
        cmd_govern::answering_seat(store, task)
    }

    fn current_project(&self, store: &Store, args: &Args, index: &crate::resolve::Index) -> Result<Option<String>, i32> {
        cmd_agent::current_project(store, args, index)
    }

    fn hand_off(&self, store: &Store, task: &str, to: Option<&str>, reason: &str) {
        cmd_agent::hand_off(store, task, to, reason)
    }

    fn thread_kind(&self, store: &Store, task: &str) -> Option<String> {
        crate::cmd_resume::thread_for_task(store, task).map(|th| th.kind)
    }

    fn ran_in_seat(&self, store: &Store, seat: &str, since: &str) -> String {
        cmd_agent::ran_in_seat(store, seat, since)
    }

    fn tell_as(
        &self,
        kind: &str,
        place: &dyn crate::place::Place,
        seat: &crate::place::Seat,
        text: &str,
    ) -> crate::place::Result<crate::place::Delivery> {
        crate::agent_commands::of(kind).tell(place, seat, text)
    }

    fn end_when_idle(&self, store: &Store, seat: &str) -> Result<(), String> {
        end_seat_when_idle(store, seat)
    }

    fn wait_idle(&self, seat: &str) {
        wait_for_pane(seat)
    }

    fn end_exit_when_idle(&self, store: &Store, seat: &str) -> Result<(), String> {
        end_exit_when_idle(store, seat)
    }

    fn census(&self) -> Option<Vec<(String, String)>> {
        let mut heard = false;
        let mut out = Vec::new();
        for backend in crate::place::local_backends() {
            if let Ok(census) = backend.census() {
                heard = true;
                out.extend(census.seats().map(|s| (s.seat.as_str().to_string(), s.label.clone())));
            }
        }
        heard.then_some(out)
    }
}

impl Fleet {
    /// The backends that could hold this seat: every local one, less backend when
    /// no backend is running here to hold it. See [`Fleet`].
    pub fn here(_seat: &str) -> impl Iterator<Item = Box<dyn crate::place::Place>> {
        crate::place::local_backends().into_iter()
    }

    /// A compound opencode seat reading `Working` that opencode's own database
    /// says finished with, more than a minute ago.
    ///
    /// **Only that one state, and only for opencode.** The frozen screen has
    /// been seen to lie in exactly one direction — `working` for ever, on a
    /// busy frame it never repainted — and `idle` is the safe direction to be
    /// wrong in: a seat wrongly called idle gets a sentence typed at it, and a
    /// seat wrongly called working waits for ever.
    ///
    /// **A live turn still reads `working`,** which is the half of the test that
    /// keeps this honest: `opencode_settled` requires a *completed* turn older
    /// than the threshold, so a session mid-stream is untouched whatever the
    /// screen says.
    ///
    /// Said every pass rather than once per seat, and that is deliberate here
    /// where it is not for the others: the repair is the reconciler's *finding*,
    /// and a governor reading `cycle.log` after a frozen seat has been sitting
    /// there for an hour wants to see it said for the whole hour. It costs one
    /// line a minute on a seat that is broken, which is nothing against a run
    /// that has stalled on it.
    pub fn overrule_frozen_opencode(
        &self,
        compound: &crate::place_compound::Compound,
        seat: &str,
        raw: State,
    ) -> State {
        if raw != State::Working {
            return raw;
        }
        let session = compound.session_of(&Seat::new(seat));
        let finished = (!session.is_empty())
            .then(|| crate::agent_commands::opencode_finished_at(&session))
            .flatten();
        crate::cycle::overrule(raw, finished, util::epoch_secs())
    }
}


/// Why a leg or a piece did not start when its row's hub lease was refused.
const REFUSED: &str = "the hub lease was refused";

/// A row the open of a leg or a piece (`part`) moved from `todo` to `doing`, put
/// back when it did not start after all (its hub lease was refused, or its seat
/// did not open, `why`): `todo`, said in its log. Not under a sibling piece
/// opened since, which is still running.
fn put_back_todo(store: &Store, id: &str, part: &str, why: &str) {
    store.locked(|| {
        let Some(mut t) = store.find_task(id) else { return };
        let sibling = crate::pieces::record(&t).pieces.iter().any(|p| p.state == crate::pieces::State::Running);
        if t.status() == crate::model::Status::Doing && !sibling {
            t.set_status(crate::model::Status::Todo);
            t.log(&format!("→ todo: its {part} did not start, {why}"));
            let _ = store.save_task(&t);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Project, Task};
    use crate::place::Delivery;

    /// **The flip** (`compound-112`): a spawn that says nothing gets compound.
    ///
    /// Asserted through `Place::name` rather than by matching on a type,
    /// because what this row changed is which backend a caller is HANDED, and
    /// a test that reached for the concrete type would pass just as happily
    /// with the arms the other way round.
    ///
    /// `--compound` is kept working deliberately: every spawn on `chrome-port`,
    /// `compound-parity`, `backend-out` and `native-window` carried it while the
    /// default pointed the other way, and a script or a work order that still
    /// says it should not start opening panes somewhere else.
    #[test]
    fn a_spawn_that_names_no_backend_opens_on_compound() {
        let args = |flags: &[&str]| {
            let mut argv = vec!["spawn".to_string(), "t-1".to_string()];
            argv.extend(flags.iter().map(|f| f.to_string()));
            Args::parse(argv)
        };
        assert_eq!(chosen(&args(&[])), Chosen::Compound, "the default since compound-112");
        assert_eq!(
            chosen(&args(&["--compound"])),
            Chosen::Compound,
            "and the migration's own flag still means what it said"
        );
        assert_eq!(
            chosen(&args(&["--headless"])),
            Chosen::Headless,
            "headless is unchanged and still wins"
        );
    }

    /// `spawn --backend` opened the seat on backend and its claim then read compound's
    /// census, because the claim is a synthesised command line that carried none
    /// of the caller's flags — no session, no tree, and the held-by guard asked
    /// the wrong backend. Asserted as a round trip through [`chosen`], the one
    /// reader of the flags, so the mapping cannot drift from it: whatever
    /// backend a spawn chose, the claim it makes chooses the same.
    #[test]
    fn the_claim_a_spawn_makes_reads_the_backend_the_spawn_opened_the_seat_on() {
        for c in [Chosen::Headless, Chosen::Compound] {
            let flags: Vec<(&str, &str)> = backend_flag(c).into_iter().collect();
            assert_eq!(
                chosen(&Args::synth("claim", &["t-1"], &flags)),
                c,
                "{c:?} must survive being handed to claim"
            );
        }
        assert_eq!(backend_flag(Chosen::Compound), None, "the default is said by saying nothing");
    }

    fn seat(tag: &str) -> Store {
        let root = std::env::temp_dir().join(format!("wsp-place-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let store = Store::at(root.clone(), root.join("state"));
        store.ensure_dirs().unwrap();
        store
    }

    /// The store is always reachable, and it is the whole of what a row with
    /// nothing written on it gets.
    ///
    /// `~/wsp/tasks/<id>.md` is the one prompt `core-041`'s replay of `ui-007`
    /// had left, and `render-033` stopped on the same path. Granted whole
    /// rather than as `tasks/`, on `core-027` d2's rule: allowing one directory
    /// moves the same stall one command later, to a handbook or a worklist.
    #[test]
    fn every_seat_may_read_the_store_it_is_recorded_in() {
        let store = seat("reach-store");
        let out = reach(&store, None, None, None);
        assert_eq!(
            (out.allow, out.deny),
            (vec![store.root.clone()], vec![]),
            "wsp knows where it keeps its own record; nothing here is guessed"
        );
    }

    /// Every seat may read what it builds against and write where scratch
    /// goes, and neither is a fact about its row.
    ///
    /// `wsp-125`: three compound seats in one evening stopped on
    /// `~/.cargo/registry/src`, on `wsp verify`'s own warm tree, and on `/dev`
    /// with `/tmp`. The registry and the toolchain are this machine's and are
    /// only asserted when they exist; the warm tree and `/dev` are made certain
    /// here. And a scratch directory that holds the tree is an ancestor of it,
    /// refused for the reason every ancestor is: it covers the sibling trees.
    #[test]
    fn every_seat_may_read_what_it_builds_against_and_write_its_scratch() {
        let store = seat("reach-machine");
        std::fs::create_dir_all(store.state.join("warm/compound-0/tree")).unwrap();
        let out = reach(&store, None, None, Some("/nowhere/near"));
        assert!(
            out.read.contains(&util::real(&store.state.join("warm").display().to_string())),
            "`wsp verify` tells a seat where its results are; reading them is not a question — {out:?}"
        );
        assert!(out.scratch.contains(&"/dev".into()), "`cat /dev/null` asks about `/dev/*` — {out:?}");
        assert!(
            !out.read.iter().chain(out.allow.iter()).any(|d| d.starts_with("/dev")),
            "/dev is scratch, reached and written, never a read-only reach — {out:?}"
        );
        let cargo = util::real("~/.cargo/registry/src");
        if std::env::var_os("CARGO_HOME").is_none() && cargo.is_dir() {
            assert!(out.read.contains(&cargo), "the source a Rust build is made from — {out:?}");
        }

        let under = reach(&store, None, None, Some("/tmp/wsp-reach-machine/.worktrees/t"));
        assert!(
            !under.scratch.iter().any(|d| d.ends_with("tmp")),
            "a scratch directory above the tree covers every tree beside it — {under:?}"
        );
    }

    /// A ref outside the tree becomes the directory it sits in, and a ref
    /// inside it becomes nothing at all.
    ///
    /// `refs` is how a row says *the work is over there* — a spec, a design
    /// note, a sibling repository — and it is per-row and finite, which is the
    /// whole reason it is preferred to a standing grant. A relative ref names
    /// something the agent's own worktree already holds, so granting a reach to
    /// it would be a rule about the agent's own directory in a policy whose
    /// only subject is leaving it.
    #[test]
    fn a_ref_that_points_out_of_the_tree_becomes_the_directory_it_sits_in() {
        let store = seat("reach-refs");
        let tree = std::env::temp_dir().join("wsp-reach-refs-tree/.worktrees/ui-009");
        let spec = std::env::temp_dir().join("wsp-reach-refs-spec");
        let mut t = Task::new("read the spec", "ui-009");
        t.refs = vec!["src/model.rs".into(), spec.join("surface.md").display().to_string()];
        store.save_task(&t).unwrap();

        let out = reach(&store, Some("ui-009"), None, Some(&tree.display().to_string()));
        assert!(
            out.allow.contains(&spec),
            "the directory the ref sits in, because that is opencode's unit — {out:?}"
        );
        assert!(
            !out.allow.iter().any(|d| d.starts_with(&tree)),
            "a relative ref is a file the worktree already holds — {out:?}"
        );
    }

    /// A ref above the agent's own tree is still refused, and the project's own
    /// root is the one thing that is not.
    ///
    /// Three agents asked for `~/claude/wsp/*` and none of them needed it: two
    /// were reaching for the handbook's *"`README.md` at the root"* in the main
    /// checkout while holding a copy in their own tree, and one wanted `git
    /// worktree add`, which a linked worktree runs from where it stands. But
    /// the reason a **ref** is refused *mechanically* rather than merely left
    /// out is stronger than any of that: a tree lives at
    /// `<checkout>/.worktrees/<task>` and an `external_directory` rule is a path
    /// rule and not an operation rule, so under `core-041`'s `edit: allow` a
    /// grant on any directory above it is write access to every sibling
    /// worktree — every other agent's uncommitted work — as well as to the
    /// shared checkout. `ui-001`'s agent, allowed the parent by hand, edited
    /// `src/cmd_task.rs` in the main checkout and had to `git apply -R` its way
    /// back out. `wsp-123` grants the project's root and pays for it with a
    /// deny on the worktrees under it; a ref is nobody's project, so it buys
    /// nothing and is still refused.
    #[test]
    fn a_ref_above_the_agents_own_tree_is_refused_and_only_a_projects_root_is_not() {
        let store = seat("reach-parent");
        let checkout = std::env::temp_dir().join("wsp-reach-parent-checkout");
        let tree = checkout.join(".worktrees/ui-010");
        let mut t = Task::new("touch the trunk", "ui-010");
        // Written down as a ref, which is the only route it could arrive by and
        // the one that looks most like permission. It is still refused.
        t.refs = vec![checkout.join("README.md").display().to_string()];
        store.save_task(&t).unwrap();

        let out = reach(&store, Some("ui-010"), None, Some(&tree.display().to_string()));
        assert_eq!(
            (&out.allow, &out.deny),
            (&vec![store.root.clone()], &vec![]),
            "a rule on the parent covers every sibling tree under it — {out:?}"
        );
    }

    /// A seat is refused every root of the project its row is in — its trunk
    /// and the trees beside its own — and asked about none of them.
    ///
    /// **`wsp-123`.** A compound seat was configured with a reach that named
    /// the **wsp** store and nothing else, and two such seats each stopped on
    /// `external_directory` within ninety seconds of starting, one of them for
    /// `~/claude/compound`, the trunk of the project they were working in. A
    /// grant would have silenced it and made the trunk writeable; Ed's answer
    /// was that the trunk is not writeable, permanently, and work happens in
    /// worktrees. So the roots come from the row's project and are refused, and
    /// a project nobody has heard of is covered by having a project.
    ///
    /// `compound`'s two roots are the shape that matters, and both are
    /// asserted: `wsp-112` made `roots_of` name every root so a caller that can
    /// tell them apart does, and a deny that took only the first would leave
    /// `~/claude/wsp` asking a person exactly as this row's did. A ref into the
    /// root the seat stands in is dropped — its own tree holds the file — and a
    /// ref into the other root survives, as an allow the config writes after
    /// the deny.
    #[test]
    fn a_seat_is_refused_every_root_of_its_project_and_asked_about_none() {
        let store = seat("reach-root");
        let home = std::env::temp_dir().join("wsp-reach-root-home");
        let _ = std::fs::remove_dir_all(&home);
        let mut compound = Project::new("compound");
        compound.roots = vec![
            home.join("compound").display().to_string(),
            home.join("wsp").display().to_string(),
        ];
        store.save_project(&compound).unwrap();
        let mut t = Task::new("work in a project of two roots", "compound-201");
        t.project = Some("compound".into());
        t.refs = vec![
            home.join("compound/docs/ux-design.md").display().to_string(),
            home.join("wsp/docs/wire.md").display().to_string(),
        ];
        store.save_task(&t).unwrap();
        // The tree is where `wsp checkout` puts it, inside the first root.
        let tree = home.join("compound/.worktrees/compound-201");

        // No project named by the caller, so this is the row's own — which is
        // how `spawn` calls it and how a resumed seat is answered too.
        let out = reach(&store, Some("compound-201"), None, Some(&tree.display().to_string()));
        assert_eq!(
            out.deny,
            vec![home.join("compound"), home.join("wsp")],
            "the trunk the seat's tree stands in, and the project's other root — {out:?}"
        );
        assert!(
            !out.allow.iter().any(|d| d.starts_with(home.join("compound"))),
            "a ref into the trunk reopens it one directory at a time — {out:?}"
        );
        assert!(
            out.allow.contains(&home.join("wsp/docs")),
            "a ref into the other root is a person's, and survives the deny — {out:?}"
        );

        // And the same project reached by name rather than through the row,
        // which is the custodian's route: the same refusal.
        let named = reach(&store, None, Some("compound"), Some(&tree.display().to_string()));
        assert_eq!(named.deny, out.deny, "a scope and a row are the same question — {named:?}");
    }

    /// A project's root is resolved, not written as a person typed it.
    ///
    /// The 2026-09-27 drive behind `wsp-123` is what showed opencode matching
    /// the **resolved** path: a rule naming a symlinked root matches nothing at
    /// all, which is this row's own failure — a seat prompting inside its own
    /// project — wearing a different hat. A root that does not exist resolves to
    /// itself and refuses nothing that exists, which is the right answer for a
    /// project whose checkout lives on another machine.
    #[test]
    fn a_projects_root_is_resolved_because_opencode_matches_the_resolved_path() {
        let store = seat("reach-real");
        let real = std::env::temp_dir().join("wsp-reach-real-compound");
        let _ = std::fs::remove_dir_all(&real);
        std::fs::create_dir_all(&real).unwrap();
        let link = std::env::temp_dir().join("wsp-reach-real-link");
        let _ = std::fs::remove_file(&link);
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let mut p = Project::new("linked");
        p.roots = vec![link.display().to_string()];
        store.save_project(&p).unwrap();

        let out = reach(&store, None, Some("linked"), Some("/nowhere/near"));
        assert_eq!(
            out.deny,
            vec![real.canonicalize().unwrap()],
            "the path opencode compares against — {out:?}"
        );
    }

    /// One rule where one rule answers, because opencode's `*` spans separators.
    ///
    /// Measured in `render-014`'s own log: a request for
    /// `/var/…/T/opencode/render-014-before/*` matched a rule written as
    /// `/var/…/T/opencode/*`. So a directory under one already named is noise,
    /// and a policy nobody can read is how a policy stops being read.
    #[test]
    fn a_directory_already_covered_by_one_above_it_is_not_written_twice() {
        let store = seat("reach-nested");
        let mut t = Task::new("two paths, one place", "ui-011");
        // Both under the store, which every seat can already reach.
        t.refs = vec![
            store.root.join("notes/a.md").display().to_string(),
            store.root.join("notes/deeper/b.md").display().to_string(),
        ];
        store.save_task(&t).unwrap();

        let out = reach(&store, Some("ui-011"), None, Some("/nowhere/near"));
        assert_eq!(
            (&out.allow, &out.deny),
            (&vec![store.root.clone()], &vec![]),
            "the store already answers for everything under it — {out:?}"
        );
    }

    /// Every way the tier can be wrong, and the fact that none of them costs a
    /// workspace.
    ///
    /// The three refusals are three different mistakes. A typo is the one the
    /// flag exists to catch early, because the alternative is an agent that
    /// starts, is refused its model by Claude Code in a pane nobody is watching
    /// and is reported here as never having become ready. A tier without
    /// `--agent` is a sentence about an agent that is never started, and
    /// dropping it silently is exactly the failure mode of the `--effort`
    /// warning this validation was written against. A tier on a kind wsp has no
    /// vocabulary for would be passed on by nobody: `Plain::args` sends
    /// nothing, so accepting it would be wsp saying it started `codex` on haiku
    /// and starting it on whatever codex defaults to.
    #[test]
    fn a_mistyped_tier_is_refused_before_anything_is_opened() {
        let (g, i) = (BTreeMap::new(), Index::new(vec![]));
        let nowhere = Scope { governors: &g, index: &i, list: None, project: None };
        let none =
            |flags: &[(&str, &str)]| tier(&Args::synth("spawn", &["t-1"], flags), "claude", true, &nowhere);

        assert_eq!(none(&[]).unwrap(), (None, None), "no flag must send no argument at all");
        assert_eq!(
            none(&[("model", "opus[1m]"), ("effort", "low")]).unwrap(),
            (Some("opus[1m]".into()), Some("low".into())),
            "what was typed is what is passed on"
        );

        let err = none(&[("model", "opsu")]).unwrap_err();
        assert!(err.contains("opsu") && err.contains("sonnet"), "the typo and the list: {err}");
        let err = none(&[("model", "claude-opus-5")]).unwrap_err();
        assert!(err.contains("claude-opus-5"), "a full name is not an alias: {err}");
        let err = none(&[("effort", "hi")]).unwrap_err();
        assert!(err.contains("xhigh"), "an ignored effort is a session that lied: {err}");

        let err = tier(&Args::synth("spawn", &["t-1"], &[("model", "opus")]), "claude", false, &nowhere)
            .unwrap_err();
        assert!(err.contains("--agent"), "a tier with nothing to start it: {err}");

        let err = tier(&Args::synth("spawn", &["t-1"], &[("model", "opus")]), "codex", true, &nowhere)
            .unwrap_err();
        assert!(err.contains("claude"), "wsp does not know how codex spells a model: {err}");
    }

    /// A tier nobody can leave alone is refused for the spawn that would leave
    /// it alone, and allowed for the one that would not.
    ///
    /// Both halves, because a refusal with no way through is a dead end and the
    /// way through is the half that will be doubted. The measurement is on
    /// `Kind::unattended`; what is asserted here is only that a background spawn
    /// reads it and a focused one does not, and that the sentence a person gets
    /// names the tier they typed rather than the rule that caught it.
    #[test]
    fn a_tier_that_cannot_be_left_alone_is_refused_unless_somebody_is_going_to_the_pane() {
        let (g, i) = (BTreeMap::new(), Index::new(vec![]));
        let nowhere = Scope { governors: &g, index: &i, list: None, project: None };
        let background = |m: &str| {
            tier(&Args::synth("spawn", &["t-1"], &[("model", m)]), "claude", true, &nowhere)
        };

        let err = background("haiku").unwrap_err();
        assert!(err.contains("haiku"), "the tier that was typed: {err}");
        assert!(err.contains("manual mode"), "and what is actually missing on it: {err}");
        assert!(err.contains("--focus") && err.contains("sonnet"), "and both ways on: {err}");

        assert!(background("haiku[1m]").is_err(), "a bigger window is the same tier");
        assert!(background("sonnet").is_ok(), "the tiers that hold their own are untouched");
        assert!(background("opus[1m]").is_ok(), "including with the suffix on");

        let flags = [("model", "haiku"), ("focus", "true")];
        let focused = tier(&Args::synth("spawn", &["t-1"], &flags), "claude", true, &nowhere);
        assert!(focused.is_ok(), "somebody is going to the pane: {focused:?}");
    }

    /// A tree with a seat in the middle of it: `wsp` is governed, `robustness`
    /// and `data` are under it and empty, `tooling` is above it.
    fn governed_tree() -> (BTreeMap<String, Value>, Index) {
        let mut wsp = Project::new("wsp");
        wsp.parent = Some("tooling".into());
        let mut rob = Project::new("robustness");
        rob.parent = Some("wsp".into());
        let seated = [(
            "wsp".to_string(),
            json!({ "workspace": "w9", "host": util::hostname() }),
        )]
        .into_iter()
        .collect();
        (seated, Index::new(vec![Project::new("tooling"), wsp, rob]))
    }

    /// The default, and the sentence it exists for: a spawn onto work with a
    /// seat above it starts at sonnet and medium effort with nothing typed.
    ///
    /// Both shapes of "above", because the trigger is `seat_for`'s walk and not
    /// a lookup: `wsp` has the seat, so work in `wsp` finds it at its own level
    /// and work in `robustness` finds it one step up — the same walk a hand
    /// raised in `robustness` takes to reach the same agent.
    #[test]
    fn governed_work_with_no_tier_stated_starts_at_sonnet_and_medium() {
        let (g, i) = governed_tree();
        let at = |project| {
            let scope = Scope { governors: &g, index: &i, list: None, project: Some(project) };
            tier(&Args::synth("spawn", &["t-1"], &[("agent", "true")]), "claude", true, &scope)
        };

        let both = (Some("sonnet".to_string()), Some("medium".to_string()));
        assert_eq!(at("wsp").unwrap(), both, "the seat is on this very project");
        assert_eq!(at("robustness").unwrap(), both, "and one step up is still above it");
        assert_eq!(
            at("tooling").unwrap(),
            (None, None),
            "a seat answers for what is under it and not for what is over it"
        );
    }

    /// And the seat itself is exempt: `--govern` onto the same scope keeps
    /// whatever the settings file says.
    ///
    /// d5 measured the residue of a cheap tier and it was precisely the seat's
    /// own work — no review note, and the change description left in an
    /// overview that is then injected into every later spawn on the task. The
    /// role that sequences, reviews and writes the notes is the worst place in
    /// the fleet to route down, so the flag that takes it is the one flag that
    /// turns this off. Workers cheap, seats on the settings tier.
    #[test]
    fn a_govern_spawn_onto_the_same_scope_keeps_the_settings_tier() {
        let (g, i) = governed_tree();
        let scope = Scope { governors: &g, index: &i, list: None, project: Some("robustness") };
        let flags = [("govern", "true")];
        let out = tier(&Args::synth("spawn", &["robustness"], &flags), "claude", true, &scope);
        assert_eq!(
            out.unwrap(),
            (None, None),
            "a seat spawned under a seat is still a seat"
        );
    }

    /// One word about the tier suppresses the whole default rather than filling
    /// in the other half of it.
    ///
    /// `--effort high` on governed work is a person saying *this one is hard*,
    /// and answering it with `sonnet at high effort` would be wsp finishing a
    /// sentence somebody else started — a spawn that ran at a tier its spawner
    /// never chose, which is the failure the printing is here to prevent and
    /// not one to reintroduce from the other end.
    #[test]
    fn one_word_about_the_tier_suppresses_the_default_rather_than_completing_it() {
        let (g, i) = governed_tree();
        let scope = Scope { governors: &g, index: &i, list: None, project: Some("robustness") };
        let stated = |flags: &[(&str, &str)]| {
            tier(&Args::synth("spawn", &["t-1"], flags), "claude", true, &scope).unwrap()
        };

        assert_eq!(
            stated(&[("effort", "high")]),
            (None, Some("high".into())),
            "the model is left to the settings file, not defaulted to sonnet"
        );
        assert_eq!(
            stated(&[("model", "opus[1m]")]),
            (Some("opus[1m]".into()), None),
            "and the effort is left alone, not defaulted to medium"
        );
    }

    /// Ungoverned work spawns exactly as it did before this existed: no tier on
    /// the command line, nothing on the claim, nothing printed.
    ///
    /// Three ways to be ungoverned and all of them are the ordinary state — no
    /// seat anywhere, no agent to start one for, and a kind that has no
    /// vocabulary for these words. The last is a decline and not a refusal: a
    /// tier nobody typed may never be the reason a spawn fails.
    #[test]
    fn work_with_no_seat_above_it_spawns_exactly_as_it_did_before() {
        let (g, i) = governed_tree();
        let none = BTreeMap::new();
        let flags = [("agent", "true")];
        let out = |governors, kind, agent, project| {
            let scope = Scope { governors, index: &i, list: None, project };
            tier(&Args::synth("spawn", &["t-1"], &flags), kind, agent, &scope).unwrap()
        };

        assert_eq!(out(&none, "claude", true, Some("wsp")), (None, None), "nobody is governing");
        assert_eq!(out(&g, "claude", true, None), (None, None), "work in no project at all");
        assert_eq!(
            out(&g, "claude", false, Some("wsp")),
            (None, None),
            "a terminal with no agent in it has no tier to run at"
        );
        assert_eq!(
            out(&g, "codex", true, Some("wsp")),
            (None, None),
            "and a kind wsp cannot say `sonnet` to is left alone rather than refused"
        );
    }

    /// And the refusal happens before `place.open`, which is the whole reason
    /// it is read at the top of `place_work` rather than where the agent starts.
    ///
    /// A tier checked after the workspace exists has already cost a workspace, a
    /// claim and a worktree, and the person now has to `wsp despawn` before they
    /// can retype the word. `Opens` panics in `start`, so this also asserts
    /// nothing tried to run an agent at a tier that was refused.
    #[test]
    fn a_refused_tier_leaves_no_workspace_behind() {
        let _guard = no_backend();
        let store = seat("tier");
        store.save_project(&Project::new("robustness")).unwrap();

        let place = Opens(std::cell::RefCell::new(Vec::new()));
        let flags = [("project", "robustness"), ("agent", "true"), ("model", "opsu")];
        let code = place_work(&place, &store, &Args::synth("spawn", &[], &flags));

        assert_eq!(code, 2, "a mistyped tier is a usage error");
        assert!(place.0.borrow().is_empty(), "a workspace was opened for a spawn that cannot start");

        let _ = std::fs::remove_dir_all(&store.root);
    }

    /// A worklist is something to **govern** and not a place to work, and that
    /// is the whole of what `--govern` had to learn.
    ///
    /// `governors.json` is keyed on a scope now — a project id or a worklist
    /// slug — so `wsp spawn -p <slug> --govern` is the same command pointed at
    /// the other half of one key space, and it needs no flag of its own. What
    /// it must *not* do is write the slug into `project`: that field is what
    /// the pane is standing in, it fills `WSP_PROJECT` and resolves the cwd,
    /// and a custodian whose brief was about a project that does not exist is
    /// the near miss the guard above this refuses to make.
    #[test]
    fn a_worklist_is_something_to_govern_rather_than_a_place_to_work() {
        use crate::model::Worklist;
        let store = seat("govern-list");
        store.save_worklist(&Worklist::new("batch", "Overnight batch")).unwrap();
        store.save_project(&Project::new("robustness")).unwrap();
        let index = Index::new(store.projects());

        let named = |flags: &[(&str, &str)]| resolve(&store, &Args::synth("spawn", &[], flags), &index);
        let w = named(&[("project", "batch"), ("govern", "true")]).expect("a list is a scope");
        assert_eq!(w.list.as_deref(), Some("batch"));
        assert_eq!(w.project, None, "and not a project to stand in");

        // Bare, it is the same answer: the slug is a name `--govern` knows.
        let w = resolve(&store, &Args::synth("spawn", &["batch"], &[("govern", "true")]), &index)
            .expect("named without -p");
        assert_eq!(w.list.as_deref(), Some("batch"));

        // Without `--govern` it is not a spawn target at all, and the message
        // says so in the words of the thing that was asked for.
        let err = named(&[("project", "batch")]).err().expect("a list is not a place to work");
        assert!(err.contains("batch"), "{err}");
        // A project still resolves exactly as it did, `--govern` or not.
        for flags in [vec![("project", "robustness")], vec![("project", "robustness"), ("govern", "true")]] {
            let w = named(&flags).unwrap();
            assert_eq!(w.project.as_deref(), Some("robustness"));
            assert_eq!(w.list, None);
        }

        let _ = std::fs::remove_dir_all(&store.root);
    }

    /// `-p` beside an id does not get to be the answer, and the cost of
    /// letting it be is the whole of `wsp-143`.
    ///
    /// `wsp spawn <id> -p <project> --agent` is not a shape anybody invented:
    /// it is what the usage line has printed since `-p` was optional, and on
    /// 2026-10-04 a governor typed it and got a pane with no claim, no brief
    /// and no tree of its own — a project seat, standing in the trunk, holding
    /// nothing, saying it had opened `claude`. Nothing in the output was
    /// false, and everything the command was for had been dropped on the way
    /// in. So the positional is resolved first, always, and `-p` beside it is
    /// an assertion about where that work sits rather than a second answer.
    ///
    /// The two are not allowed to disagree, because the disagreement is the
    /// near miss that costs: a task claimed in one project's root, briefed
    /// about another, and branched in neither.
    #[test]
    fn a_task_named_beside_its_project_is_still_a_task() {
        let store = seat("needle");
        let mut hub = Project::new("tokenhub");
        hub.roots = vec!["/tmp/tokenhub".into()];
        store.save_project(&hub).unwrap();
        store.save_project(&Project::new("other")).unwrap();
        let mut t = Task::new("open the pane", "tokenhub-009");
        t.project = Some("tokenhub".into());
        store.save_task(&t).unwrap();

        let index = Index::new(store.projects());
        let w = resolve(
            &store,
            &Args::synth("spawn", &["tokenhub-009"], &[("project", "tokenhub")]),
            &index,
        )
        .expect("the task, not the project it sits in");
        assert_eq!(w.task.as_deref(), Some("tokenhub-009"), "the id that was named");
        assert_eq!(w.project.as_deref(), Some("tokenhub"), "and the project it is in");

        // An alias names the same project and is still the same project.
        let w = resolve(
            &store,
            &Args::synth("spawn", &["tokenhub-009"], &[("project", "token")]),
            &index,
        )
        .expect("an alias for its own project");
        assert_eq!(w.task.as_deref(), Some("tokenhub-009"));

        // Disagreement is refused before anything is opened, and names both
        // sides, because one of them is what the person meant.
        let err = resolve(
            &store,
            &Args::synth("spawn", &["tokenhub-009"], &[("project", "other")]),
            &index,
        )
        .err()
        .expect("a task cannot be spawned in another project's root");
        assert!(err.contains("tokenhub-009") && err.contains("other"), "{err}");

        // And `-p` on its own is untouched: a project seat is still a project.
        let w = resolve(&store, &Args::synth("spawn", &[], &[("project", "other")]), &index)
            .expect("a project is a place to work");
        assert_eq!(w.project.as_deref(), Some("other"));
        assert_eq!(w.task, None);

        let _ = std::fs::remove_dir_all(&store.root);
    }

    /// Every way `--on` can be wrong, and the sentence each one earns.
    ///
    /// They are four different problems — a typo, a machine you retired, a
    /// machine that is down, and a daemon that is not running — and the fix for
    /// each is different, so one "cannot spawn on mb2" for all four would be
    /// the least useful thing this could say. The unreachable case carries what
    /// the daemon last saw, because that line is the whole answer to "why can I
    /// not spawn on mb2".
    #[test]
    fn saying_where_is_checked_before_anything_is_opened() {
        use crate::model::Machine;
        use crate::store::MachineLive;
        let store = seat("errs");
        let on = |v: &str| Args::synth("spawn", &["t-1"], &[("on", v)]);

        assert!(placement(&store, &Args::synth("spawn", &["t-1"], &[])).unwrap().is_none(),
            "no flag is this machine, which is what every existing caller passes");

        let err = placement(&store, &on("mb2")).unwrap_err();
        assert!(err.contains("this seat has none"), "{err}");

        store.save_machine(&Machine::new("mb2", "mb2")).unwrap();
        let err = placement(&store, &on("mb3")).unwrap_err();
        assert!(err.contains("there is mb2"), "a typo is told what there was: {err}");

        let err = placement(&store, &on("mb2")).unwrap_err();
        assert!(err.contains("is `wsp daemon` running"), "nothing has reported: {err}");

        store.set_machine_live("mb2", &MachineLive {
            reachable: false,
            error: "ssh: no route to host".into(),
            ..Default::default()
        });
        let err = placement(&store, &on("mb2")).unwrap_err();
        assert!(err.contains("no route to host"), "what the daemon saw: {err}");

        // Connected with nothing said of its wire is not a spawn target.
        store.set_machine_live("mb2", &MachineLive { reachable: true, ..Default::default() });
        let err = placement(&store, &on("mb2")).unwrap_err();
        assert!(err.contains("no wire version"), "{err}");

        // A wire that is not ours is refused with both numbers and the side that is behind.
        let ours = crate::place_compound::wire_version();
        store.set_machine_live("mb2", &MachineLive { reachable: true, wire: Some(ours - 1), ..Default::default() });
        let err = placement(&store, &on("mb2")).unwrap_err();
        assert!(err.contains(&format!("v{ours}/v{}", ours - 1)), "both numbers: {err}");
        assert!(err.contains("compound-sup is behind"), "and which binary: {err}");

        store.set_machine_live("mb2", &MachineLive { reachable: true, wire: Some(ours), ..Default::default() });
        assert_eq!(placement(&store, &on("mb2")).unwrap().as_deref(), Some("mb2"),
            "connected and matching is enough to spawn before the check has run");

        let mut retired = store.machine("mb2").unwrap();
        retired.status = "retired".into();
        store.save_machine(&retired).unwrap();
        let err = placement(&store, &on("mb2")).unwrap_err();
        assert!(err.contains("retired"), "{err}");

        let _ = std::fs::remove_dir_all(&store.root);
    }

    /// What a seat is opened with, which is the whole of what `spawn` says to a
    /// backend before anything is running in it.
    ///
    /// `WSP_PROJECT` and `WSP_TASK` are the part that matters and the part
    /// nothing else can supply: backend does not persist an environment across a
    /// restart, so this is exact for the life of the session and the claim is
    /// what is durable. A seat opened without them leaves every pane inside it
    /// inferring what it is for from a path.
    #[test]
    fn a_seat_is_opened_knowing_what_it_is_for() {
        let work = Work {
            task: Some("t-260817-004".into()),
            project: Some("robustness".into()),
            label: "robustness/004 · a title".into(),
            list: None,
            primary: false,
        };
        let o = order(&work, Some("~/claude/wsp"), Some("mb2"), false, None, false);
        assert_eq!(o.label, "robustness/004 · a title");
        assert_eq!(o.cwd.as_deref(), Some("~/claude/wsp"), "expanded by the backend, not here");
        assert_eq!(o.on.as_deref(), Some("mb2"));
        // `show` is the one thing here that is scaffolding rather than shape:
        // until `arrange` has an implementor there is no spec to declare focus
        // into, so this is where `--focus` has to be said. See `Order::show`.
        assert!(!o.show, "--focus has nowhere else to be said yet");
        assert_eq!(o.env.get("WSP_TASK").map(String::as_str), Some("t-260817-004"));
        assert_eq!(o.env.get("WSP_PROJECT").map(String::as_str), Some("robustness"));

        // A project spawn has no task: absent, or emptied when the caller
        // carried one of its own (`wsp-203`), which is the only strip there is.
        let proj =
            Work { task: None, project: Some("robustness".into()), label: "robustness".into(), list: None, primary: false };
        let o = order(&proj, None, None, true, None, false);
        assert!(unset(&o.env, "WSP_TASK"));
        assert!(o.on.is_none());
        assert!(o.show);
    }

    /// The kind's own configuration is part of the order, and it is composed
    /// where the `WSP_*` set is composed rather than beside it.
    ///
    /// `core-038`: it was composed at the call site, in `spawn` and nowhere
    /// else, and `resume` built the same order out of the same parts and took
    /// only the first of them — so a resumed opencode ran with no permission
    /// policy and `core-020` d1's brake could never fire. What this asserts is
    /// the shape that makes that unwriteable: a caller says who is going to sit
    /// in the seat, and one function answers what that means.
    #[test]
    fn a_seat_opened_for_an_agent_carries_the_kinds_own_configuration() {
        let work = Work {
            task: Some("oc-001".into()),
            project: Some("core".into()),
            label: "core/001 · a title".into(),
            list: None,
            primary: false,
        };
        let brief = std::path::PathBuf::from("/tmp/briefs/oc-001.md");
        let o = order(
            &work,
            None,
            None,
            false,
            Some(Occupant { kind: "opencode", brief: Some(&brief), reach: &Reach::default(), packet: false }),
            false,
        );
        let cfg = o.env.get("OPENCODE_CONFIG_CONTENT").expect("opencode was given no config");
        assert!(cfg.contains("permission"), "the brake is what the config is for: {cfg}");
        assert!(cfg.contains("/tmp/briefs/oc-001.md"), "the brief is named in it: {cfg}");
        assert_eq!(o.env.get("WSP_TASK").map(String::as_str), Some("oc-001"),
            "the kind's half is added to what every seat gets, not instead of it");

        // A seat with nothing starting in it is a terminal in the right tree,
        // and configuring a runtime nobody is launching would be a variable in
        // a shell somebody else is about to type in.
        let bare = order(&work, None, None, false, None, false);
        assert!(bare.env.get("OPENCODE_CONFIG_CONTENT").is_none());

        // And every kind that needs nothing gets byte-for-byte what it got
        // before the channel existed — asserted as the kind's own contribution.
        //
        // `claude.env == bare.env` stood here and is not the claim it reads as:
        // `seat_env` opens with `place::shed_env`, and comparing two of those
        // is comparing two readings of the live process environment taken at
        // different instants. `place::shed_keys` carries why, and what it cost
        // (`robustness-099`). Not fixed by taking `util::env_lock` instead: the
        // neighbours are right to set what they read, and a claim about one
        // kind should not need the whole suite to hold still.
        assert!(
            agent_commands::of("claude").env(Some(&brief), &Reach::default()).is_empty(),
            "a kind that needs no configuring is unchanged"
        );
        // …and the seat it is composed into is an ordinary one, which is the
        // other half of `unchanged` and the half `seat_env` could break.
        let seat = Some(Occupant { kind: "claude", brief: Some(&brief), reach: &Reach::default(), packet: false });
        let claude = order(&work, None, None, false, seat, false);
        assert_eq!(claude.env.get("WSP_TASK").map(String::as_str), Some("oc-001"));
        assert!(claude.env.get("OPENCODE_CONFIG_CONTENT").is_none(), "one kind's spelling reached another's seat");
    }

    #[test]
    fn only_a_packet_seat_has_the_instruction_files_switched_off() {
        let work = Work { task: Some("t-1".into()), project: Some("p".into()), label: "l".into(), list: None, primary: false };
        let seat = |packet| {
            let occ = Some(Occupant { kind: "claude", brief: None, reach: &Reach::default(), packet });
            order(&work, None, None, false, occ, false).env
        };
        assert_eq!(seat(true).get("CLAUDE_CODE_DISABLE_CLAUDE_MDS").map(String::as_str), Some("1"));
        // Not `1`: run from a short-start seat the caller's own is shed, which
        // is an empty override rather than an absence.
        assert!(seat(false).get("CLAUDE_CODE_DISABLE_CLAUDE_MDS").is_none_or(|v| v.is_empty()));
        assert_eq!(seat(true).get("WSP_TASK").map(String::as_str), Some("t-1"), "added to the seat's own, not instead");
    }

    /// The other half of the same order: an agent spawned from inside an agent
    /// is a new session and inherits none of the spawning session's identity.
    ///
    /// Left in, `CLAUDE_CODE_CHILD_SESSION` tells the child it is somebody's
    /// sub-session and it saves no transcript — so it works, looks right, and
    /// leaves no record, which is worst exactly when somebody is measuring. The
    /// argument and the measurement are on `place::CHILD_MARKER`; what this
    /// asserts is that the strip is in the order rather than in a `env -u`
    /// incantation the caller has to remember.
    #[test]
    fn a_spawned_agent_is_not_handed_the_spawning_session() {
        let work = Work { task: None, project: None, label: "probe".into(), list: None, primary: false };
        let o = order(&work, None, None, false, None, false);
        assert_eq!(
            o.env.get(crate::place::CHILD_MARKER).map(String::as_str),
            Some(""),
            "the spawned agent will save no transcript and say so in one truncated line"
        );
        for (k, v) in &o.env {
            assert!(
                !crate::place::shed(k) || v.is_empty(),
                "{k}={v} is the caller's session, handed to the seat"
            );
        }
    }

    /// A seat's variable that carries no value: never set, or emptied over the
    /// caller's — which every backend delivers as unset or as empty, and every
    /// reader takes as absent.
    fn unset(env: &BTreeMap<String, String>, key: &str) -> bool {
        env.get(key).map_or(true, |v| v.is_empty())
    }

    /// A seat is told who it is, and is nobody it was not told. `wsp-203`: a
    /// governor spawned from wsp-149's pane started as wsp-149, in wsp-149's
    /// run group, because compound's agent is this process's child and every
    /// `WSP_` name it was not handed again came through.
    ///
    /// Asserted against a caller's names rather than the live environment, so
    /// it needs nobody else's test to hold still.
    #[test]
    fn a_seat_spawned_from_a_members_pane_is_not_that_member() {
        let caller: Vec<String> = [
            "WSP_TASK",
            "WSP_PROJECT",
            crate::cycle::OWNED_LIST,
            crate::cycle::OWNED_GROUP,
            "WSP_TERSE",
            crate::base::seat::SEAT_ENV,
            "WSP_SOMETHING_ADDED_LATER",
            "WSP_HOME",
            "WSP_STATE",
            "WSP_NO_CYCLE",
            "PATH",
        ]
        .map(String::from)
        .to_vec();
        let get = |env: &BTreeMap<String, String>, k: &str| env.get(k).cloned();

        // A custodian on a list owns neither a task nor a project.
        let governor = seat_env_over(&caller, None, None, None, true);
        for k in ["WSP_TASK", "WSP_PROJECT", crate::cycle::OWNED_LIST, crate::cycle::OWNED_GROUP, "WSP_SOMETHING_ADDED_LATER"] {
            assert_eq!(get(&governor, k).as_deref(), Some(""), "{k} is the member's, handed to its governor");
        }
        assert_eq!(get(&governor, "WSP_TERSE").as_deref(), Some("1"), "and it is still a custodian");

        // A member a governor spawns gets its own task, and not its spawner's terseness.
        let member = seat_env_over(&caller, None, Some("wsp"), Some("wsp-9"), false);
        assert_eq!(get(&member, "WSP_TASK").as_deref(), Some("wsp-9"));
        assert_eq!(get(&member, "WSP_PROJECT").as_deref(), Some("wsp"));
        assert_eq!(get(&member, "WSP_TERSE").as_deref(), Some(""), "a governor's terseness reached a member");

        // Which store, and the switches a person set on the shell, are kept.
        for k in ["WSP_HOME", "WSP_STATE", "WSP_NO_CYCLE", "PATH"] {
            assert_ne!(get(&governor, k).as_deref(), Some(""), "{k} is not an identity and was emptied");
        }
    }

    /// `wsp-331`: every seat is born with the build shims first on its PATH,
    /// a custodian's as much as a member's, because the tree hold is correctness
    /// and a governor can build too.
    #[test]
    fn a_seat_is_born_with_the_build_shims_first_on_its_path() {
        let iso = crate::util::isolated("seat-shims");
        for (custodian, task) in [(true, None), (false, Some("wsp-9"))] {
            let env = seat_env_over(&[], None, Some("wsp"), task, custodian);
            let path = env.get("PATH").expect("a PATH that finds cargo is wrapped");
            let shims = iso.state().join("shims");
            assert!(path.starts_with(&format!("{}:", shims.display())), "{path}");
            assert!(shims.join("cargo").exists());
        }
    }

    /// A list's rows, as one group: enough for the spawn to read its members.
    fn list_of(store: &Store, id: &str, rows: &[(&str, &str)]) {
        use crate::model::{Group, Task, Worklist};
        for (task, project) in rows {
            let mut t = Task::new("a row", task);
            t.project = Some(project.to_string());
            store.save_task(&t).unwrap();
        }
        let mut w = Worklist::new(id, "Overnight batch");
        w.set_groups(&[Group {
            members: rows.iter().map(|(t, _)| t.to_string()).collect(),
            cap: None,
            stop: String::new(),
            verdict: String::new(),
            verdict_caption: String::new(),
            landed: Vec::new(),
            agent: String::new(),
            member_agents: Default::default(),
            checks: Vec::new(),
            stop_checks: Vec::new(),
            kind: String::new(),
            together: false,
            weight: String::new(),
            member_weights: Default::default(),
            id: None,
            caption: String::new(),
        }]);
        store.save_worklist(&w).unwrap();
    }

    fn rooted(store: &Store, project: &str) -> String {
        let root = store.root.join(format!("root-{project}"));
        std::fs::create_dir_all(&root).unwrap();
        let mut p = Project::new(project);
        p.roots = vec![root.display().to_string()];
        store.save_project(&p).unwrap();
        root.display().to_string()
    }

    /// A custodian on a list stands where its project's governor would: the
    /// root most of its rows are in. Not in whatever tree its spawner stood in
    /// (`wsp-203`), and not at home, where Claude Code's folder-trust prompt
    /// exits the agent on the Enter that submits its order (`wsp-219`).
    #[test]
    fn a_list_governor_stands_at_the_root_its_members_are_in() {
        let _guard = no_backend();
        std::env::remove_var("WSP_BACKEND_PANE_ID");
        std::env::remove_var("WSP_BACKEND_WORKSPACE_ID");
        let store = seat("govern-list-cwd");
        let (few, most) = (rooted(&store, "few"), rooted(&store, "most"));
        list_of(&store, "batch", &[("t-1", "few"), ("t-2", "most"), ("t-3", "most")]);
        let place = Started(std::cell::RefCell::new(Vec::new()), std::cell::RefCell::new(Vec::new()));
        let flags = [("project", "batch"), ("govern", "true"), ("kind", "opencode")];
        place_work(&place, &store, &Args::synth("spawn", &[], &flags));
        let cwd = place.1.borrow().first().and_then(|o| o.cwd.clone());
        assert_eq!(cwd.as_deref(), Some(most.as_str()), "the root holding most rows, not {few} and not home");
        let _ = std::fs::remove_dir_all(&store.root);
    }

    /// `wsp-767`: a list's own seat stands in its list's project root, never a
    /// member's. `retro-8` began with a row in a project with no root, and the
    /// seat could not be reseated for want of a directory.
    #[test]
    fn a_list_seat_stands_in_its_projects_root_when_its_first_member_has_none() {
        let _guard = no_backend();
        std::env::remove_var("WSP_BACKEND_PANE_ID");
        std::env::remove_var("WSP_BACKEND_WORKSPACE_ID");
        let store = seat("list-seat-home-root");
        let (home, other) = (rooted(&store, "home"), rooted(&store, "other"));
        store.save_project(&Project::new("bare")).unwrap();
        list_of(&store, "batch", &[("t-1", "bare"), ("t-2", "other"), ("t-3", "other")]);
        let mut w = store.worklist("batch").unwrap();
        w.project = Some("home".into());
        store.save_worklist(&w).unwrap();
        let index = Index::new(store.projects());
        assert_eq!(list_seat_root(&store, &index, "batch"), Some(home.clone()), "the list's own project, not {other}");

        // With no root there, the members' is still the answer it was.
        let mut w = store.worklist("batch").unwrap();
        w.project = Some("bare".into());
        store.save_worklist(&w).unwrap();
        assert_eq!(list_seat_root(&store, &index, "batch"), Some(other.clone()));
        assert!(list_has_no_root(&store, "batch").contains("project bare has no root"));

        // And it is what the spawn opens the seat in.
        let mut w = store.worklist("batch").unwrap();
        w.project = Some("home".into());
        store.save_worklist(&w).unwrap();
        let place = Started(std::cell::RefCell::new(Vec::new()), std::cell::RefCell::new(Vec::new()));
        let flags = [("project", "batch"), ("govern", "true"), ("kind", "opencode")];
        place_work(&place, &store, &Args::synth("spawn", &[], &flags));
        let cwd = place.1.borrow().first().and_then(|o| o.cwd.clone());
        assert_eq!(cwd.as_deref(), Some(home.as_str()));
        let _ = std::fs::remove_dir_all(&store.root);
    }

    /// `wsp-935`: a spawn handed an id an earlier seat had drops the ending
    /// still owed to that one, which would otherwise despawn this one.
    #[test]
    fn a_spawn_drops_the_ending_still_owed_under_the_id_it_is_handed() {
        use crate::verification::{Ending, Pass};
        let _guard = no_backend();
        std::env::remove_var("WSP_BACKEND_PANE_ID");
        std::env::remove_var("WSP_BACKEND_WORKSPACE_ID");
        let store = seat("spawn-reused-id");
        let root = rooted(&store, "few");
        list_of(&store, "batch", &[("t-1", "few")]);
        let mut t = store.find_task("t-1").unwrap();
        let mut pass = Pass::opened(None, None);
        pass.pane = Some("w9:p1".into());
        crate::verification::write(&mut t, &[pass]);
        store.save_task(&t).unwrap();
        let place = Started(std::cell::RefCell::new(Vec::new()), std::cell::RefCell::new(Vec::new()));
        let flags = [("project", "batch"), ("govern", "true"), ("kind", "opencode")];
        place_work(&place, &store, &Args::synth("spawn", &[], &flags));
        assert_eq!(place.1.borrow().first().and_then(|o| o.cwd.clone()), Some(root), "a seat was opened");
        assert_eq!(crate::verification::passes(&store.find_task("t-1").unwrap())[0].ending, Ending::Ended);
        let _ = std::fs::remove_dir_all(&store.root);
    }

    /// With no root to stand in, the custodian is refused before a seat is
    /// opened, rather than started wherever wsp was called from — `/`, from
    /// the daemon's tick, which is how 57 list reseats opened and closed.
    #[test]
    fn a_list_with_no_rooted_member_is_refused_before_a_seat_is_opened() {
        let _guard = no_backend();
        std::env::remove_var("WSP_BACKEND_PANE_ID");
        std::env::remove_var("WSP_BACKEND_WORKSPACE_ID");
        let store = seat("govern-list-unrooted");
        store.save_project(&Project::new("bare")).unwrap();
        list_of(&store, "batch", &[("t-1", "bare")]);
        let place = Started(std::cell::RefCell::new(Vec::new()), std::cell::RefCell::new(Vec::new()));
        let flags = [("project", "batch"), ("govern", "true"), ("kind", "opencode")];
        assert_eq!(place_work(&place, &store, &Args::synth("spawn", &[], &flags)), 2);
        assert!(place.1.borrow().is_empty(), "a seat was opened for an agent with nowhere to stand");
        let _ = std::fs::remove_dir_all(&store.root);
    }

    /// wsp-853: a spawn onto a blocked or finished row is refused before a
    /// seat is opened, so a refused claim leaves no empty pane behind (two were
    /// opened on compounding-894 before the claim refused it).
    #[test]
    fn a_spawn_onto_a_blocked_or_done_row_opens_no_seat() {
        let _guard = no_backend();
        std::env::remove_var("WSP_BACKEND_PANE_ID");
        std::env::remove_var("WSP_BACKEND_WORKSPACE_ID");
        let store = seat("spawn-refused-status");
        let root = rooted(&store, "core");
        for status in [crate::model::Status::Blocked, crate::model::Status::Done] {
            let mut t = crate::model::Task::new("a row", "core-1");
            t.project = Some("core".into());
            t.set_status(status);
            if status == crate::model::Status::Blocked {
                t.log("blocked: which way?");
            }
            store.save_task(&t).unwrap();
            let place = Started(std::cell::RefCell::new(Vec::new()), std::cell::RefCell::new(Vec::new()));
            let flags = [("agent", "true"), ("kind", "opencode"), ("cwd", root.as_str())];
            assert_eq!(place_work(&place, &store, &Args::synth("spawn", &["core-1"], &flags)), 1, "{status:?}");
            assert!(place.1.borrow().is_empty(), "{status:?}: a seat was opened for a claim that is refused");
        }
        let _ = std::fs::remove_dir_all(&store.root);
    }

    /// The rule itself: a root or a tree of one passes; nothing, or a
    /// directory outside every project, is refused and the reason names the
    /// trust prompt rather than the socket it eventually shows up as.
    #[test]
    fn an_agent_starts_only_in_a_project_root_or_a_tree_of_one() {
        let store = seat("grounded");
        let root = rooted(&store, "core");
        let tree = format!("{root}/.worktrees/core-001");
        let sub = format!("{root}/crates/x");
        for dir in [&tree, &sub] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let index = Index::new(store.projects());
        assert_eq!(grounded(&index, Some(&root)), Ok(root.clone()));
        assert_eq!(grounded(&index, Some(&tree)), Ok(tree.clone()), "a member's tree is beneath its trunk");
        assert_eq!(grounded(&index, Some(&sub)), Ok(sub.clone()));
        for refused in [None, Some("/"), Some("~")] {
            let why = grounded(&index, refused).expect_err("an agent was allowed to start outside every project");
            assert!(why.contains("No, exit"), "{why}");
        }
        let _ = std::fs::remove_dir_all(&store.root);
    }

    /// The two sub-projects the backlog is split into have no checkout of
    /// their own — `wsp/render` and `wsp/data` are two halves of one tree. A
    /// spawn that read only a project's own `roots` put the agent wherever the
    /// caller happened to be standing, which for a panel is wherever it was
    /// installed.
    #[test]
    fn a_project_with_no_root_of_its_own_inherits_one() {
        let mut parent = Project::new("wsp");
        parent.roots = vec!["~/claude/wsp".into()];
        let mut child = Project::new("render");
        child.parent = Some("wsp".into());
        let mut orphan = Project::new("tooling");
        orphan.parent = Some("nowhere".into());

        let index = Index::new(vec![parent, child, orphan]);
        assert_eq!(index.root_of("wsp").as_deref(), Some("~/claude/wsp"));
        assert_eq!(index.root_of("render").as_deref(), Some("~/claude/wsp"));
        assert_eq!(index.root_of("tooling"), None, "a missing parent ends the walk");
        assert_eq!(index.root_of("nothing-here"), None);
    }

    /// A cycle in `parent` is a store anyone can write by hand, and `doctor`
    /// reports it rather than the walk hanging on it.
    #[test]
    fn a_parent_cycle_does_not_spin() {
        let mut a = Project::new("a");
        a.parent = Some("b".into());
        let mut b = Project::new("b");
        b.parent = Some("a".into());
        assert_eq!(Index::new(vec![a, b]).root_of("a"), None);
    }

    /// wsp-112: a project with one root answers `root_for` exactly as
    /// `root_of` does — the ordinary case is unaffected by a project ever
    /// having a second root, and by whatever the row names.
    #[test]
    fn a_project_with_one_root_answers_root_for_the_same_as_root_of() {
        let mut wsp = Project::new("wsp");
        wsp.roots = vec!["~/claude/wsp".into()];
        let index = Index::new(vec![wsp]);
        assert_eq!(index.root_for("wsp", &[]), index.root_of("wsp"));
        assert_eq!(
            index.root_for("wsp", &["no/such/file.rs".into()]),
            Some("~/claude/wsp".into()),
            "a file no root holds does not change a one-root project's answer"
        );
    }

    /// wsp-451: a project with two roots sends a row to the first root that
    /// holds the files it names, and a ref to the *other* root — a file the row
    /// reads — decides nothing. `compounding-125` and `-128` carried
    /// `refs: ~/claude/compound` and had their trees built there, though their
    /// work was `spikes/web-chrome` in `compounding`.
    #[test]
    fn a_row_is_rooted_by_the_files_it_names_never_by_its_refs() {
        let env = crate::util::isolated("root-for-named");
        let (compound, compounding) = (env.path("compound"), env.path("compounding"));
        crate::testkit::repo_at(&compound, &[("canvas-gpui/lib.rs", "")], "compound: first");
        crate::testkit::repo_at(&compounding, &[("spikes/web-chrome/app.ts", "")], "compounding: first");
        let mut p = Project::new("compounding");
        p.roots = vec![compound.display().to_string(), compounding.display().to_string()];
        let index = Index::new(vec![p]);

        let mut t = Task::new("tidy the chrome", "compounding-125");
        t.project = Some("compounding".into());
        t.refs = vec![compound.display().to_string()];
        t.body = "## Overview\nChange `spikes/web-chrome/app.ts`.\n\n## Packet\nfile: spikes/web-chrome/app.ts\n".into();
        assert_eq!(t.named_paths(), vec!["spikes/web-chrome/app.ts".to_string()]);
        assert_eq!(
            index.root_for("compounding", &t.named_paths()),
            Some(compounding.display().to_string()),
            "the ref names compound, the files are in compounding"
        );
        // And the tree is made there.
        let root = index.root_for("compounding", &t.named_paths()).unwrap();
        let tree = crate::cmd_checkout::tree_for(&Store::open(), &root, "compounding-125");
        assert!(tree.as_deref().is_some_and(|d| d.contains("compounding/.worktrees/compounding-125")), "{tree:?}");

        // A row naming nothing keeps the first root; one naming files no root holds has none.
        assert_eq!(index.root_for("compounding", &[]), Some(compound.display().to_string()));
        assert_eq!(index.root_for("compounding", &["spikes/gone/x.ts".into()]), None, "{}", crate::resolve::NO_ROOT_HOLDS);
    }

    /// compounding-613: a row filed in one project whose packet names files only
    /// another project's root holds is refused at spawn, naming that project,
    /// before any seat is opened.
    #[test]
    fn a_row_whose_files_are_another_projects_is_refused_at_spawn_before_a_seat() {
        crate::cycle::install_seats(&crate::cmd_spawn::Fleet);
        let _guard = no_backend();
        std::env::remove_var("WSP_BACKEND_PANE_ID");
        std::env::remove_var("WSP_BACKEND_WORKSPACE_ID");
        let store = seat("wrong-project");
        let (mine, theirs) = (rooted(&store, "mine"), rooted(&store, "theirs"));
        std::fs::create_dir_all(format!("{theirs}/src")).unwrap();
        std::fs::write(format!("{theirs}/src/filing.rs"), "").unwrap();
        std::fs::create_dir_all(format!("{mine}/lean")).unwrap();
        std::fs::write(format!("{mine}/lean/own.rs"), "").unwrap();
        let place = Told(std::cell::RefCell::new(Vec::new()), std::cell::RefCell::new(Vec::new()), std::cell::RefCell::new(Vec::new()));
        let flags = [("agent", "true"), ("kind", "opencode"), ("no-tree", "true")];
        for (id, file, want) in [("t-1", "src/filing.rs", 1), ("t-2", "lean/own.rs", 0)] {
            let mut m = crate::model::Task::new("a row", id);
            m.project = Some("mine".into());
            m.status_raw = crate::model::Status::Todo.as_str().into();
            m.body = format!("## Overview\nChange `{file}`.\n");
            store.save_task(&m).unwrap();
            assert_eq!(place_work(&place, &store, &Args::synth("spawn", &[id], &flags)), want, "{id}");
        }
        assert_eq!(place.1.borrow().len(), 1, "only the row in its own project was seated");
    }

    /// wsp-1089 (`wsp-hub-006`): a row naming a directory of its own project,
    /// relative or by its whole path, is seated there though the only files it
    /// names are another's; so is one a decision since the refusal says stays.
    #[test]
    fn a_row_holding_its_seam_or_decided_to_stay_is_seated_though_it_names_another_projects_files() {
        crate::cycle::install_seats(&crate::cmd_spawn::Fleet);
        let _guard = no_backend();
        std::env::remove_var("WSP_BACKEND_PANE_ID");
        std::env::remove_var("WSP_BACKEND_WORKSPACE_ID");
        let store = seat("own-seam");
        let (hub, other) = (rooted(&store, "hub"), rooted(&store, "other"));
        std::fs::create_dir_all(format!("{hub}/crates/ledger")).unwrap();
        std::fs::create_dir_all(format!("{other}/docs")).unwrap();
        std::fs::write(format!("{other}/docs/agents.md"), "").unwrap();
        let place = Told(std::cell::RefCell::new(Vec::new()), std::cell::RefCell::new(Vec::new()), std::cell::RefCell::new(Vec::new()));
        let flags = [("agent", "true"), ("kind", "opencode"), ("no-tree", "true")];
        let refused = format!("{}hub: {}", crate::resolve::REFUSED_IN, crate::resolve::wrong_project("hub", "other"));
        let cites = "See docs/agents.md.".to_string();
        let rows = [
            ("t-1", format!("{cites} Seam: its crates/ledger."), None, 0),
            ("t-2", format!("{cites} Seam: `{hub}/crates/ledger/`."), None, 0),
            ("t-3", format!("{cites} Seam: the send path, and/or its schema."), None, 1),
            ("t-4", cites.clone(), Some("Stays in hub; do not move it."), 0),
            ("t-5", cites.clone(), Some("The refusal is right."), 1),
        ];
        for (id, overview, decided, want) in rows {
            let mut m = crate::model::Task::new("a row", id);
            m.project = Some("hub".into());
            m.status_raw = crate::model::Status::Todo.as_str().into();
            m.body = format!("## Overview\n{overview}\n");
            if let Some(text) = decided {
                m.log(&refused);
                crate::decisions::decide_task(&mut m, text, &[]);
            }
            store.save_task(&m).unwrap();
            assert_eq!(place_work(&place, &store, &Args::synth("spawn", &[id], &flags)), want, "{id}");
        }
    }

    /// wsp-1089: which words say a row stays, and that they count only after a
    /// refusal of its project.
    #[test]
    fn a_decision_says_stays_only_in_words_that_say_it_and_only_of_a_refused_project() {
        let row = |project: &str, text: &str| {
            let mut t = crate::model::Task::new("a row", "t-1");
            t.log(&format!("{}{project}: {}", crate::resolve::REFUSED_IN, crate::resolve::wrong_project(project, "wsp")));
            crate::decisions::decide_task(&mut t, text, &[]);
            t
        };
        for text in [
            "Stays.",
            "Stays in wsp-hub; do not move it to wsp.",
            "answering m-1: Not a misfile: the work is in wsp-hub",
            "Released in wsp-hub, not moved; start it at the next step.",
            "do not move it",
        ] {
            assert!(crate::resolve::stays_decided(&row("wsp-hub", text), "wsp-hub"), "{text}");
        }
        for text in ["Move it to wsp.", "It does not stay in wsp-hub.", "stays blocked until it is moved"] {
            assert!(!crate::resolve::stays_decided(&row("wsp-hub", text), "wsp-hub"), "{text}");
        }
        assert!(!crate::resolve::stays_decided(&row("wsp", "It stays in wsp-hub."), "wsp"), "another project's name");
        assert!(!crate::resolve::stays_decided(&row("wsp-hub", "Stays."), "wsp"), "refused in another project");
        let mut unrefused = crate::model::Task::new("a row", "t-2");
        crate::decisions::decide_task(&mut unrefused, "do not move the file", &[]);
        assert!(!crate::resolve::stays_decided(&unrefused, "wsp-hub"), "no refusal to answer");
    }

    /// wsp-999 (`compound-react-127`): a row moved with `wsp mv -p` kept the
    /// packet generated in its old project, whose `file:` lines are the old
    /// project's files, and every spawn in the new project refused it as filed
    /// in the wrong one. The move drops a generated packet, so the moved row is
    /// seated; a twin whose project changed without `mv` is still refused.
    #[test]
    fn a_row_moved_to_another_project_is_seated_there() {
        crate::cycle::install_seats(&crate::cmd_spawn::Fleet);
        let _guard = no_backend();
        std::env::remove_var("WSP_BACKEND_PANE_ID");
        std::env::remove_var("WSP_BACKEND_WORKSPACE_ID");
        let store = seat("moved-row");
        let (old, new) = (rooted(&store, "old"), rooted(&store, "new"));
        std::fs::create_dir_all(format!("{old}/spikes/web-chrome")).unwrap();
        std::fs::write(format!("{old}/spikes/web-chrome/app.ts"), "").unwrap();
        std::fs::create_dir_all(format!("{new}/src")).unwrap();
        let packet = format!("## Packet\n{}\nChange the chrome.\nfile: spikes/web-chrome/app.ts\n", crate::packet::GENERATED);
        for id in ["t-1", "t-2"] {
            let mut m = crate::model::Task::new("a row", id);
            m.project = Some("old".into());
            m.status_raw = crate::model::Status::Todo.as_str().into();
            m.body = format!("## Overview\nThe chrome is stale.\n\n{packet}");
            store.save_task(&m).unwrap();
        }
        assert_eq!(crate::cmd_task::mv(&store, &Args::synth("mv", &["t-1"], &[("project", "new")])), 0);
        let mut twin = store.find_task("t-2").unwrap();
        twin.project = Some("new".into());
        store.save_task(&twin).unwrap();

        let moved = store.find_task("t-1").unwrap();
        assert_eq!(moved.project.as_deref(), Some("new"));
        assert!(moved.section(crate::packet::SECTION).is_none(), "{}", moved.body);
        assert!(moved.body.contains("its generated packet named old's files"), "{}", moved.body);

        let place = Told(std::cell::RefCell::new(Vec::new()), std::cell::RefCell::new(Vec::new()), std::cell::RefCell::new(Vec::new()));
        let flags = [("agent", "true"), ("kind", "opencode"), ("no-tree", "true")];
        assert_eq!(place_work(&place, &store, &Args::synth("spawn", &["t-2"], &flags)), 1, "the old packet is refused");
        assert_eq!(place_work(&place, &store, &Args::synth("spawn", &["t-1"], &flags)), 0, "the moved row is seated");
        assert_eq!(place.1.borrow().len(), 1, "the moved row, and only it, was seated");
    }

    /// wsp-112: `roots_of` is `root_of`'s walk with nothing dropped — every
    /// root a project (or its nearest root-bearing ancestor) declared, not
    /// just the first.
    #[test]
    fn roots_of_names_every_root_root_of_would_have_narrowed_to_one() {
        let mut compound = Project::new("compound");
        compound.roots = vec!["~/claude/compound".into(), "~/claude/wsp".into()];
        let index = Index::new(vec![compound]);
        assert_eq!(
            index.roots_of("compound"),
            Some(vec!["~/claude/compound".to_string(), "~/claude/wsp".to_string()])
        );
        assert_eq!(index.root_of("compound").as_deref(), Some("~/claude/compound"));
    }

    /// The sentence an agent is handed work with has one definition and two
    /// cases, and the case is decided by whether the hook has already run with
    /// this claim in place.
    ///
    /// A spawned agent's has: `spawn` claims before it starts the agent, so the
    /// payload is at the top of its context and asking for it again is a wasted
    /// round-trip — which at request 1 is a full context re-read, ~35K on the
    /// measurement that prompted this, against ~700 for the duplicated text.
    /// An agent the panel hands work to has been running since before the claim
    /// existed, so it genuinely has to fetch, and `--session` makes that one
    /// call rather than a dozen `wsp show`s.
    #[test]
    fn only_the_agent_whose_hook_missed_the_claim_is_asked_to_fetch() {
        let spawned = work_order("t-260815-033", Handover::Spawned);
        assert!(spawned.contains("t-260815-033"));
        assert!(!spawned.contains("wsp brief"), "the hook has already injected it: {spawned}");

        let running = work_order("t-260815-033", Handover::Running);
        assert!(running.contains("t-260815-033"));
        assert!(running.contains("wsp brief --session"), "the whole payload in one call: {running}");
    }

    /// The third case, and it is a different job rather than a different route
    /// to the same one.
    ///
    /// What it must not say is the thing every other work order says: pick up
    /// this task and finish it. A custodian that claims work is the failure the
    /// position was built out of — the seat on the night this came from
    /// borrowed robustness-022 to have somewhere to stand, and every surface in
    /// wsp then described it as an agent working that task.
    #[test]
    fn a_custodian_is_told_the_job_rather_than_handed_a_task() {
        let text = work_order("robustness", Handover::Custodian);
        assert!(text.contains("custodian of the robustness project"), "{text}");
        assert!(!text.starts_with("You have been claimed"), "that is the other job: {text}");
        assert!(text.contains("should not claim"), "and it has to be said: {text}");
        // What the seat still does, and the one thing it must not become. A
        // gate is the failure mode with the widest blast radius — every agent
        // under it waiting on a round-trip — so it is named.
        for owed in ["decision", "direction", "record", "authorise"] {
            assert!(text.contains(owed), "the work order drops `{owed}`: {text}");
        }
        // `wsp-134`: the steps are wsp's and the seat does no active work, so
        // the order says both — the seat that used to sequence and review is
        // told who does it now, and that it may stop.
        assert!(text.contains("wsp runs the steps"), "who sequences now: {text}");
        assert!(text.contains("Do not review, rebase, test or land"), "no active work: {text}");
        // `wsp-149`: the order used to answer "if that is needed" with a hand
        // spawn, which is a governor starting its own reviewer beside the
        // verifier wsp already started. A spawn is for work outside the run.
        assert!(text.contains("never spawn, verify, nudge or relay a step of the run"), "{text}");
        assert!(text.contains("you are told when it does"), "and that it may stop: {text}");
        // `wsp-524`: a member left with no seat is the run's to reseat, not the governor's.
        assert!(text.contains("is reseated by the run within minutes"), "the run reseats: {text}");
        // No fetch. `--govern` records the slot before the agent starts, so its
        // `SessionStart` hook has already run `wsp brief` with the slot in
        // place — asking again at request 1 is a whole context re-read.
        assert!(!text.contains("wsp brief"), "the hook has already injected it: {text}");
        // And the rotation (`core-049`, one verb since `core-050`). The
        // command is spelled out, because a sentence that says "rotate" without
        // the command is one an agent at 3am improvises around; and the
        // three-step composition it replaced is gone, not standing beside it —
        // its third step was the one that could be skipped.
        // Only for a group run by hand, since `wsp-134`: a group with an
        // `agent:` line is rotated by wsp when its barrier passes.
        assert!(
            text.contains("govern robustness --rotate"),
            "the work order drops the rotation step: {text}"
        );
        assert!(!text.contains("--govern"), "the old composition, still in prose beside the verb: {text}");
        assert!(!text.contains("end your session"), "an ending the agent must remember is an ending that gets skipped: {text}");
    }

    /// The seat a custodian runs in carries `WSP_TERSE=1`, because a
    /// coordinating agent re-reads `brief` and `wip` several times an hour for
    /// a whole run and the blocks `--terse` drops are paid for by every one of
    /// those readings (`core-049`). A worker's seat sets nothing: the variable
    /// is the custodial spelling, not a default.
    #[test]
    fn a_custodians_seat_reads_terse_and_a_workers_does_not() {
        let proj = Work {
            task: None,
            project: Some("robustness".into()),
            label: "robustness".into(),
            list: None,
            primary: false,
        };
        // Unset, or emptied when the caller carried one — an empty value is
        // the only strip on the wire, and `Args::terse` reads it as off.
        let plain = order(&proj, None, None, false, None, false);
        assert!(
            unset(&plain.env, "WSP_TERSE"),
            "a bare project seat is not terse: {plain:?}"
        );
        assert!(
            unset(&plain.env, "WSP_TASK"),
            "nothing but the custodial half may turn it on"
        );

        let governing = order(&proj, None, None, false, None, true);
        assert_eq!(
            governing.env.get("WSP_TERSE").map(String::as_str),
            Some("1")
        );

        // Same for a seat on a worklist — the scope a per-batch rotation is
        // actually run on — and the session payload is unaffected either way:
        // that protection lives in `Depth::of`, which puts `--session` above
        // this variable, and is asserted there rather than duplicated here.
        let list = Work {
            task: None,
            project: None,
            label: "governor · tuning".into(),
            list: Some("tuning".into()),
            primary: false,
        };
        let on_list = order(&list, None, None, false, None, true);
        assert_eq!(
            on_list.env.get("WSP_TERSE").map(String::as_str),
            Some("1")
        );
        assert!(
            unset(&on_list.env, "WSP_PROJECT"),
            "a worklist is not a place to stand"
        );
    }

    /// A kind with no session hook says the same sentence every other spawn
    /// says, because by the time it is said the brief is already in its
    /// context.
    ///
    /// This is `core-032`. Before it, an unbriefed kind got `Handover::Running`
    /// — *"please run `wsp brief --session`"* — which is a round-trip at
    /// request 1, and under `core-020` d2's brake it is also the agent's first
    /// `bash`: driving d1 showed every opencode spawn stopping there, on the
    /// one command that tells it what it is for.
    ///
    /// The brief is not *in* this string, which is d7's correction and the
    /// whole of what changed after the revert: it is in a file the kind's own
    /// runtime loads. So what is asserted here is that the sentence stops
    /// asking, and the sentence is the one Claude Code already gets.
    #[test]
    fn a_kind_that_arrives_holding_its_brief_is_not_sent_for_it() {
        let text = handover("t-260815-033", Handover::Spawned, Route::Inline);
        assert!(!text.contains("wsp brief"), "sent to fetch what it already holds: {text}");
        assert!(text.contains("Your brief is already above"), "{text}");
        assert_eq!(
            text,
            handover("t-260815-033", Handover::Spawned, Route::Hook),
            "two ways of arriving briefed, one sentence"
        );
    }

    /// And a custodian says the same, because its sentence makes the same
    /// claim about what is above it.
    #[test]
    fn a_custodian_that_arrives_holding_its_brief_is_not_sent_for_it_either() {
        let text = handover("robustness", Handover::Custodian, Route::Inline);
        assert!(text.contains("custodian of the robustness project"), "{text}");
        assert!(!text.contains("wsp brief"), "{text}");
    }

    /// Which route each kind is on, and it is a fact about where a brief can be
    /// put rather than about how the order travels.
    ///
    /// `claude` arrives briefed from its `SessionStart` hook and must not be
    /// given it twice — `core-032` d2. `opencode` has an `instructions` key
    /// that loads a file wsp names, driven in d7. Every other kind has neither,
    /// so it is told to fetch.
    ///
    /// **`Route::Inline` is not `order_in_args`, and asserting that is the
    /// point of this test.** They were the same predicate for one commit: the
    /// brief went into a `--prompt` argv element, backend refuses `agent.start`
    /// args holding any control character, and three spawns of three were
    /// refused with `invalid_agent_argument`.
    #[test]
    fn a_kind_is_given_a_brief_where_its_own_runtime_will_read_one() {
        let laid = Laid::Written;
        assert!(route(agent_commands::of("claude"), laid) == Route::Hook);
        assert!(route(agent_commands::of("opencode"), laid) == Route::Inline);
        assert!(route(agent_commands::of("codex"), laid) == Route::Fetch);
    }

    /// A brief that could not be written is a brief that is not there, and the
    /// order must say so.
    ///
    /// The failure this guards is silent in every layer beneath it: opencode
    /// ignores an `instructions` path that does not exist without a word, so an
    /// agent whose file failed to write starts perfectly well and is told its
    /// brief is above it when nothing is. That is `core-027`'s failure exactly
    /// — an order that reads as a poor model rather than a wrong order —
    /// arriving through the new carrier.
    #[test]
    fn a_brief_that_was_not_written_is_not_claimed_to_be_there() {
        let text = handover("t-260815-033", Handover::Spawned, route(agent_commands::of("opencode"), Laid::Failed));
        assert_eq!(text, work_order("t-260815-033", Handover::Running));
        assert!(text.contains("wsp brief --session"), "{text}");
    }

    /// A kind that has to fetch gets the wording that already existed for an
    /// agent whose context does not hold its brief, rather than a fourth
    /// sentence.
    #[test]
    fn a_kind_that_cannot_be_handed_a_brief_is_told_to_fetch_one() {
        let text = handover("t-260815-033", Handover::Spawned, Route::Fetch);
        assert_eq!(text, work_order("t-260815-033", Handover::Running));
        assert!(text.contains("wsp brief --session"), "{text}");
    }

    /// The work order is ASCII, and it is not a style rule.
    ///
    /// robustness-035: a spawned agent sat with its work order typed into the
    /// input box and never submitted. The pane had the text and the agent had
    /// nothing to do, so `wsp wip` showed a healthy spawn doing no work — it
    /// fails open, which is the worst way for the loop's start verb to fail.
    /// The one thing that sentence had which every working one before it did
    /// not was an em-dash.
    ///
    /// Asserted over both cases and over the whole string rather than the one
    /// character, because the next well-meant curly quote or ellipsis costs
    /// another unattended spawn to find. Ed's call, 2026-08-17: do not use them.
    /// `wsp-171`'s second half. The restart's work order says when its tree
    /// already holds a predecessor's uncommitted work — read off the tree, so it
    /// is true whatever ended the last agent — and in ASCII on one line, since
    /// some kinds take the order in argv. The project root, where a `--no-tree`
    /// spawn starts, is somebody else's dirt and is not reported.
    #[test]
    fn a_restart_into_a_tree_holding_uncommitted_work_is_told_so_in_its_order() {
        let env = util::isolated("spawn-inherited");
        let tree = env.path("wsp-148");
        std::fs::create_dir_all(&tree).unwrap();
        let git = |dir: &std::path::Path, args: &[&str]| {
            let ok = wsp_base::calls::Command::new("git").arg("-C").arg(dir).args(args).env_remove("GIT_INDEX_FILE").status().unwrap();
            assert!(ok.success(), "git {args:?}");
        };
        git(&tree, &["init", "--quiet"]);
        let path = tree.display().to_string();
        assert_eq!(inherited("wsp-148", Some(&path)), "", "a clean tree says nothing");

        std::fs::write(tree.join("eight-hours.rs"), "fn work() {}\n").unwrap();
        std::fs::write(tree.join("notes.md"), "half way\n").unwrap();
        let said = inherited("wsp-148", Some(&path));
        assert!(said.contains("2 uncommitted path(s)") && said.contains("git status"), "{said}");
        assert!(said.is_ascii() && !said.contains('\n'), "{said:?}");
        assert_eq!(inherited("wsp-149", Some(&path)), "", "not this task's tree, not its predecessor's work");
        assert_eq!(inherited("wsp-148", None), "");
    }

    #[test]
    fn the_work_order_is_ascii_because_a_spawn_once_hung_on_one_character() {
        for how in [Handover::Spawned, Handover::Running, Handover::Custodian, Handover::Primary] {
            let text = work_order("t-260815-033", how);
            assert!(
                text.is_ascii(),
                "non-ASCII in a work order, which is what t-260817-004 was: {text}"
            );
        }
    }

    /// A backend reading off a script, one answer per poll, holding the last one
    /// for ever after.
    ///
    /// The script is the whole point: what killed robustness-041 was a *sequence*
    /// of readings rather than any single one, and a fake that can only be put
    /// in a state cannot express "empty, and then not".
    ///
    /// It holds no clock. Time is [`util::Dial`]'s, wound by the wait's own
    /// `rest` and by nothing else — which is the honest model, because waiting
    /// is the only thing in a poll loop that takes any. [`STEP`] is what one
    /// poll costs.
    struct Reads {
        script: std::cell::RefCell<std::collections::VecDeque<crate::place::Result<State>>>,
        last: std::cell::RefCell<crate::place::Result<State>>,
    }

    /// What one poll costs on the tests' clock.
    const STEP: Duration = Duration::from_millis(1);

    impl Reads {
        fn of(script: Vec<crate::place::Result<State>>) -> Reads {
            Reads {
                last: std::cell::RefCell::new(
                    script.last().cloned().unwrap_or(Ok(State::Unknown)),
                ),
                script: std::cell::RefCell::new(script.into()),
            }
        }
    }

    impl Place for Reads {
        fn state(&self, _: &Seat) -> crate::place::Result<State> {
            match self.script.borrow_mut().pop_front() {
                Some(s) => s,
                None => self.last.borrow().clone(),
            }
        }
        fn open(&self, _: &Order) -> crate::place::Result<Seat> {
            panic!("waiting does not open seats")
        }
        fn start(&self, _: &Seat, _: &Agent) -> crate::place::Result<()> {
            panic!("waiting does not start agents")
        }
        fn tell(&self, _: &Seat, _: &str) -> crate::place::Result<Delivery> {
            panic!("waiting does not talk to agents")
        }
        fn stop(&self, _: &Seat) -> crate::place::Result<()> {
            panic!("waiting does not end seats")
        }
        fn census(&self) -> crate::place::Result<crate::place::Census> {
            panic!("waiting is about one seat")
        }
        fn watch(&self, _: &mut dyn FnMut(crate::place::Event) -> bool) -> crate::place::Result<()> {
            panic!("waiting does not subscribe")
        }
        fn here(&self) -> Option<Seat> {
            panic!("waiting is about a seat it was handed")
        }
    }

    /// A kind with a fixed answer about whether its agent is alive, which counts
    /// how often it was asked.
    ///
    /// Counted because the cost of asking is a subprocess: the rule is once per
    /// `gone` and not once per poll, and a rule about frequency is not checked
    /// by a test that only looks at the answer.
    struct Says(Option<bool>, std::cell::Cell<u32>);

    impl agent_commands::Kind for Says {
        fn running(&self, _: &crate::agent_commands::Spawn) -> Option<bool> {
            self.1.set(self.1.get() + 1);
            self.0
        }
        fn args(&self, _: &crate::agent_commands::Spawn) -> Vec<String> {
            Vec::new()
        }
        fn tier(&self, _: Option<&str>, _: Option<&str>) -> std::result::Result<(), String> {
            Ok(())
        }
        fn address(
            &self,
            _: &dyn Place,
            _: &crate::agent_commands::Spawn,
        ) -> Option<crate::agent_kind::Address> {
            None
        }
        fn tell(&self, _: &dyn Place, _: &Seat, _: &str) -> crate::place::Result<Delivery> {
            panic!("readiness does not deliver work orders")
        }
        fn ran(&self, _: &str, _: &str, _: i64) -> Option<crate::agent_kind::Ran> {
            None
        }
    }

    /// A grace of thirty polls and a deadline of two thousand, on a clock that
    /// only moves when the wait rests. Nothing here sleeps.
    const GRACE: Duration = Duration::from_millis(30);
    const READY: Duration = Duration::from_millis(2_000);
    /// Ten polls to start a turn in, and two presses. Small because the clock is
    /// the test's: what these buy is arithmetic a reader can check in their
    /// head, so a bound below is a statement about the loop rather than about
    /// the machine it ran on.
    const TAKEN: Duration = Duration::from_millis(10);
    const PRESSES: u32 = 2;

    fn waiting_on(
        place: &Reads,
        how: &dyn agent_commands::Kind,
        seat: &Seat,
        clock: &util::Dial,
    ) -> Result<(), String> {
        let spawn =
            crate::agent_commands::Spawn { full: false, subagents: false, packet: false, name: "t-260817-010", seat, model: None, effort: None, order: None, resume: None, brief: None, profile: None };
        // The retry fields come from `retrying` because this test is about a
        // single attempt: a literal here would have to be updated every time the
        // retry's numbers move, for a wait that never reads them.
        let wait = Patience { ready: READY, taken: TAKEN, nudges: PRESSES, poll: STEP, gone: GRACE, clock, ..retrying(clock) };
        wait_ready(place, how, &spawn, "claude", &wait)
    }

    /// A backend that can be started into more than once, counting the starts.
    ///
    /// The states come off [`Reads`]' single script rather than one per attempt,
    /// which is deliberate: what a retry is has to be readable as a *sequence*
    /// over one seat — died, emptied, started, ready — and a fake that resets
    /// its script per attempt would let a test pass that only ever saw the
    /// first.
    ///
    /// `tell` still panics, and that is an assertion rather than a stub: nothing
    /// in the retry path may send a work order, because a work order that may
    /// already be sitting in a composer is the one thing this must not
    /// duplicate. Every test below would fail loudly if it did.
    struct Restarts {
        reads: Reads,
        starts: std::cell::Cell<u32>,
    }

    impl Restarts {
        fn of(script: Vec<crate::place::Result<State>>) -> Restarts {
            Restarts { reads: Reads::of(script), starts: std::cell::Cell::new(0) }
        }
    }

    impl Place for Restarts {
        fn start(&self, _: &Seat, _: &Agent) -> crate::place::Result<()> {
            self.starts.set(self.starts.get() + 1);
            Ok(())
        }
        fn state(&self, seat: &Seat) -> crate::place::Result<State> {
            self.reads.state(seat)
        }
        fn tell(&self, _: &Seat, _: &str) -> crate::place::Result<Delivery> {
            panic!("a retry must never send a work order")
        }
        fn open(&self, _: &Order) -> crate::place::Result<Seat> {
            panic!("a retry stays in the seat it was given")
        }
        fn stop(&self, _: &Seat) -> crate::place::Result<()> {
            panic!("a retry does not end the seat")
        }
        fn census(&self) -> crate::place::Result<crate::place::Census> {
            panic!("a retry is about one seat")
        }
        fn watch(&self, _: &mut dyn FnMut(crate::place::Event) -> bool) -> crate::place::Result<()> {
            panic!("a retry does not subscribe")
        }
        fn here(&self) -> Option<Seat> {
            panic!("a retry is about a seat it was handed")
        }
    }

    /// Two further starts, a backoff of one poll and a re-arm of one grace, on
    /// the test's clock. The numbers are small so the counts below are
    /// arithmetic rather than a statement about the machine.
    fn retrying<'a>(clock: &'a util::Dial) -> Patience<'a> {
        Patience {
            ready: READY,
            taken: TAKEN,
            nudges: PRESSES,
            poll: STEP,
            gone: GRACE,
            attempts: 2,
            backoff: STEP,
            steeper: 1,
            rearm: GRACE,
            clock,
        }
    }

    fn starting(place: &dyn Place, how: &dyn agent_commands::Kind, seat: &Seat, wait: &Patience) -> Result<(), String> {
        let spawn =
            crate::agent_commands::Spawn { full: false, subagents: false, packet: false, name: "robustness-080", seat, model: None, effort: None, order: None, resume: None, brief: None, profile: None };
        let agent = Agent { kind: "claude".into(), name: "robustness-080".into(), args: Vec::new(), key: None };
        start_agent(place, how, &spawn, &agent, "claude", wait)
    }

    /// **The failure this task is named for, recovered.** An agent that starts
    /// and dies on its way up leaves a seat with a shell in it and nothing in
    /// the composer, so there is nothing a second start could duplicate — which
    /// is the whole reason this one case is retried and a failed handover is
    /// not.
    ///
    /// The script is the sequence Ed measured on 2026-08-18: the seat reads
    /// empty past the grace, the runtime cannot say the agent is alive, and the
    /// spawn used to stop there and report a claimed task nobody was working.
    #[test]
    fn an_agent_that_died_on_its_way_up_is_started_again() {
        let dead = Says(None, std::cell::Cell::new(0));
        let dial = util::Dial::new();
        let place = Restarts::of(
            std::iter::repeat_with(|| Ok(State::Empty))
                .take(32)
                .chain([Ok(State::Idle)])
                .collect(),
        );
        assert_eq!(starting(&place, &dead, &Seat::new("w64:p1"), &retrying(&dial)), Ok(()));
        assert_eq!(place.starts.get(), 2, "the first start died and the second was made");
    }

    /// A seat whose starts the manager answers from a script, the keys each
    /// start went out under kept, and its state read off `reads`.
    struct Refuses {
        said: std::cell::RefCell<std::collections::VecDeque<crate::place::Result<()>>>,
        keys: std::cell::RefCell<Vec<Option<crate::place::Key>>>,
        reads: Reads,
    }

    impl Refuses {
        fn of(said: Vec<crate::place::Result<()>>, reads: Vec<crate::place::Result<State>>) -> Refuses {
            Refuses { said: std::cell::RefCell::new(said.into()), keys: std::cell::RefCell::new(Vec::new()), reads: Reads::of(reads) }
        }
    }

    impl Place for Refuses {
        fn start(&self, _: &Seat, agent: &Agent) -> crate::place::Result<()> {
            self.keys.borrow_mut().push(agent.key.clone());
            self.said.borrow_mut().pop_front().expect("a start the script did not expect")
        }
        fn state(&self, seat: &Seat) -> crate::place::Result<State> {
            self.reads.state(seat)
        }
        fn tell(&self, _: &Seat, _: &str) -> crate::place::Result<Delivery> {
            panic!("a start sends no work order")
        }
        fn open(&self, _: &Order) -> crate::place::Result<Seat> {
            panic!("a retry stays in the seat it was given")
        }
        fn stop(&self, _: &Seat) -> crate::place::Result<()> {
            panic!("a retry does not end the seat")
        }
        fn census(&self) -> crate::place::Result<crate::place::Census> {
            panic!("a retry is about one seat")
        }
        fn watch(&self, _: &mut dyn FnMut(crate::place::Event) -> bool) -> crate::place::Result<()> {
            panic!("a retry does not subscribe")
        }
        fn here(&self) -> Option<Seat> {
            None
        }
    }

    /// The manager's `seat.refused` for a key that already ran, as the Tcp
    /// host words it.
    fn ran_as(key: &str) -> crate::place::Result<()> {
        let seat = key.split('/').next().unwrap();
        Err(Refusal::Backend(format!(
            "the manager refused seat {seat}: Duplicate key {key} already ran seat {seat} (epoch 1), which has stopped"
        )))
    }

    #[test]
    fn ran_key_reads_the_key_of_an_already_ran_refusal_and_nothing_else() {
        let said = |r: crate::place::Result<()>| r.unwrap_err().to_string();
        assert_eq!(ran_key(&said(ran_as("cpd-9/0"))), Some("cpd-9/0"));
        assert_eq!(ran_key(&said(ran_as("wsp-038/1"))), Some("wsp-038/1"));
        assert_eq!(ran_key("the manager refused seat cpd-9: Duplicate key cpd-9/1 is already starting seat cpd-9"), None);
        assert_eq!(ran_key("the manager refused seat cpd-9: Full 4 seats run here"), None);
        assert_eq!(ran_key("claude started and then stopped in cpd-9"), None);
    }

    /// wsp-063: a key-less seat (a verifier's, a governor's) whose start was
    /// refused as a key that already ran is started again, and the retry that
    /// goes out under the seat's next key (minted by the place) starts.
    #[test]
    fn a_keyless_start_refused_as_already_ran_is_retried_and_starts() {
        let alive = Says(Some(true), std::cell::Cell::new(0));
        let dial = util::Dial::new();
        let place = Refuses::of(vec![ran_as("cpd-9/0"), Ok(())], vec![Ok(State::Empty), Ok(State::Idle)]);
        assert_eq!(starting(&place, &alive, &Seat::new("cpd-9"), &retrying(&dial)), Ok(()));
        assert_eq!(place.keys.borrow().len(), 2, "refused once, started on the retry");
    }

    /// wsp-063: and a retry refused again under the **same** key is not tried
    /// a third time: it is said once, with the key, and the start stops,
    /// rather than the run retrying the same refused start.
    #[test]
    fn a_start_refused_twice_under_the_same_key_is_not_retried_again() {
        let alive = Says(Some(true), std::cell::Cell::new(0));
        let dial = util::Dial::new();
        let place = Refuses::of(vec![ran_as("cpd-9/0"), ran_as("cpd-9/0"), Ok(())], vec![Ok(State::Empty)]);
        let why = starting(&place, &alive, &Seat::new("cpd-9"), &retrying(&dial)).unwrap_err();
        assert_eq!(place.keys.borrow().len(), 2, "two starts, never the third the patience allows");
        assert!(why.contains("refused again under key cpd-9/0, so it was not tried again"), "{why}");
        assert_eq!(why.matches("refused again").count(), 1, "said once: {why}");

        // Refused under a fresh key each time is a retry that may yet start:
        // the patience, not this rule, ends it.
        let place = Refuses::of(vec![ran_as("cpd-9/1"), ran_as("cpd-9/2"), Ok(())], vec![Ok(State::Empty), Ok(State::Empty), Ok(State::Idle)]);
        assert_eq!(starting(&place, &alive, &Seat::new("cpd-9"), &retrying(&dial)), Ok(()));
        assert_eq!(place.keys.borrow().len(), 3);
    }

    /// A manager-hosted seat (`WSP_HOST=manager`), faked: each `start` is a
    /// `seat.spawn` and each `stop` a `seat.stop`, counted; what the events say
    /// of a start is scripted; and a state read says what one said just after
    /// `seat.started` on 2026-11-17 — an empty seat, which is not yet true.
    struct Manages {
        spawns: std::cell::Cell<u32>,
        stops: std::cell::Cell<u32>,
        polls: std::cell::Cell<u32>,
        ups: std::cell::RefCell<std::collections::VecDeque<crate::place::Up>>,
        asked: std::cell::RefCell<Vec<bool>>,
    }

    impl Manages {
        fn of(ups: Vec<crate::place::Up>) -> Manages {
            Manages {
                spawns: std::cell::Cell::new(0),
                stops: std::cell::Cell::new(0),
                polls: std::cell::Cell::new(0),
                ups: std::cell::RefCell::new(ups.into()),
                asked: std::cell::RefCell::new(Vec::new()),
            }
        }
    }

    impl Place for Manages {
        fn start(&self, _: &Seat, _: &Agent) -> crate::place::Result<()> {
            self.spawns.set(self.spawns.get() + 1);
            Ok(())
        }
        fn await_up(&self, _: &Seat, by_turn: bool, _: Duration) -> Option<crate::place::Result<crate::place::Up>> {
            self.asked.borrow_mut().push(by_turn);
            Some(Ok(self.ups.borrow_mut().pop_front().expect("a start the script did not expect")))
        }
        fn state(&self, _: &Seat) -> crate::place::Result<State> {
            self.polls.set(self.polls.get() + 1);
            Ok(State::Empty)
        }
        fn stop(&self, _: &Seat) -> crate::place::Result<()> {
            self.stops.set(self.stops.get() + 1);
            Ok(())
        }
        fn tell(&self, _: &Seat, _: &str) -> crate::place::Result<Delivery> {
            panic!("a start sends no work order")
        }
        fn open(&self, _: &Order) -> crate::place::Result<Seat> {
            panic!("a start stays in the seat it was given")
        }
        fn census(&self) -> crate::place::Result<crate::place::Census> {
            panic!("a start is about one seat")
        }
        fn watch(&self, _: &mut dyn FnMut(crate::place::Event) -> bool) -> crate::place::Result<()> {
            panic!("the host's subscription is its own")
        }
        fn here(&self) -> Option<Seat> {
            None
        }
    }

    /// wsp-037: under the manager a seat that comes up normally is started
    /// once — one `seat.spawn`, no `seat.stop` — because its start is judged by
    /// the manager's events, and the state read that called it empty (and so
    /// dead, and so started again at epoch 2) is never taken.
    #[test]
    fn under_a_manager_a_seat_that_comes_up_is_started_once() {
        let blind = Says(None, std::cell::Cell::new(0));
        let dial = util::Dial::new();
        let place = Manages::of(vec![crate::place::Up::Ready]);
        assert_eq!(starting(&place, &blind, &Seat::new("cpd-242"), &retrying(&dial)), Ok(()));
        assert_eq!(place.spawns.get(), 1, "one seat.spawn");
        assert_eq!(place.stops.get(), 0, "no seat.stop");
        assert_eq!(place.polls.get(), 0, "nothing read the seat's state");
        assert_eq!(*place.asked.borrow(), vec![false], "no order in argv: seat.started is ready");
    }

    /// And a start the manager says stopped is still the start that did not
    /// survive: said as such, and retried as before.
    #[test]
    fn under_a_manager_a_start_heard_stopped_is_the_one_that_died() {
        let blind = Says(None, std::cell::Cell::new(0));
        let dial = util::Dial::new();
        let place = Manages::of(vec![crate::place::Up::Stopped]);
        let wait = Patience { attempts: 0, ..retrying(&dial) };
        let why = starting(&place, &blind, &Seat::new("cpd-243"), &wait).unwrap_err();
        assert!(why.contains("started and then stopped in cpd-243"), "{why}");
        assert_eq!(place.spawns.get(), 1);
        assert_eq!(place.polls.get(), 0, "heard, not read");
    }

    /// wsp-087: "never became ready for input" named no wait, so m1-fixes-3's
    /// 67 s failure read as a death rather than a timeout of known length. The
    /// line keeps its sentence, which readers match on, and adds the wait that
    /// ran out and what was last seen: no `seat.started` under a manager.
    #[test]
    fn under_a_manager_a_start_never_ready_names_its_timeout() {
        let blind = Says(None, std::cell::Cell::new(0));
        let dial = util::Dial::new();
        let place = Manages::of(vec![crate::place::Up::Unready]);
        let wait = Patience { attempts: 0, ..retrying(&dial) };
        let why = starting(&place, &blind, &Seat::new("cpd-401"), &wait).unwrap_err();
        assert!(why.starts_with("claude started but never became ready for input"), "the sentence readers match: {why}");
        assert!(why.contains("within 2 s"), "the wait that ran out: {why}");
        assert!(why.contains("no seat.started heard"), "what was seen: {why}");
    }

    /// And the polled start (no events to wait by) says the same, with the
    /// seat's last reading in place of the event that did not come.
    #[test]
    fn a_polled_start_never_ready_names_its_timeout_and_last_reading() {
        let alive = Says(Some(true), std::cell::Cell::new(0));
        let dial = util::Dial::new();
        let place = Restarts::of(vec![Ok(State::Working)]);
        let wait = Patience { attempts: 0, ..retrying(&dial) };
        let why = starting(&place, &alive, &Seat::new("w64:p1"), &wait).unwrap_err();
        assert!(why.starts_with("claude started but never became ready for input"), "{why}");
        assert!(why.contains("within 2 s"), "the wait that ran out: {why}");
        assert!(why.contains("last read Working"), "what the seat last said: {why}");
    }

    /// And the seat that will not clear is the one a retry must leave alone.
    ///
    /// An agent alive and never ready is the case where a second `agent.start`
    /// would either be refused by backend — `is_agent_terminal()` still holds —
    /// or, worse, land beside the first. So [`re_arm`] refuses and the spawn
    /// stops at reporting, which is what the governor's decision asked for: a
    /// partial retry, not a rewrite of the seat model.
    #[test]
    fn a_seat_that_will_not_empty_is_never_started_into_twice() {
        let quiet = Says(None, std::cell::Cell::new(0));
        let dial = util::Dial::new();
        let place = Restarts::of(vec![Ok(State::Working)]);
        let why = starting(&place, &quiet, &Seat::new("w64:p1"), &retrying(&dial)).unwrap_err();
        assert_eq!(place.starts.get(), 1, "one agent in the seat, and it stayed one");
        assert!(why.contains("still holding"), "it says why it did not try again: {why}");
    }

    /// A spawn that works costs nothing, which is the bill every healthy spawn
    /// pays for this feature and the reason the backoff is not a sleep before
    /// the first attempt.
    #[test]
    fn a_start_that_works_first_time_pays_no_backoff() {
        let alive = Says(Some(true), std::cell::Cell::new(0));
        let dial = util::Dial::new();
        let place = Restarts::of(vec![Ok(State::Idle)]);
        let began = dial.now();
        assert_eq!(starting(&place, &alive, &Seat::new("w64:p1"), &retrying(&dial)), Ok(()));
        assert_eq!(place.starts.get(), 1);
        assert_eq!(dial.now(), began, "a healthy spawn waits for nothing");
    }

    /// The bound, and it is what stops a retry becoming a loop. Three starts for
    /// two further attempts, and then the failure is reported rather than tried
    /// a fourth time.
    #[test]
    fn a_seat_that_never_holds_an_agent_is_given_up_on() {
        let dead = Says(None, std::cell::Cell::new(0));
        let dial = util::Dial::new();
        let place = Restarts::of(vec![Ok(State::Empty)]);
        let why = starting(&place, &dead, &Seat::new("w64:p1"), &retrying(&dial)).unwrap_err();
        assert_eq!(place.starts.get(), 3, "the first attempt and the two it is allowed");
        assert!(why.contains("started and then stopped"), "the last failure is what is said: {why}");
    }

    /// **The failure this task is named for, at the moment it is decided.** A
    /// backend that cannot see a live agent must not end its spawn.
    ///
    /// The script is what was recorded on 2026-08-17: `start` returns, and the
    /// seat reads empty for a stretch because backend's detection has not caught
    /// up with the agent sitting in it. The old rule returned on the first of
    /// those readings, so the work order was never sent and a claimed task sat
    /// in front of an idle agent until somebody noticed.
    ///
    /// Both halves of the new rule are asserted here: the wait survives the
    /// blind stretch, and the runtime is asked about it once per [`GRACE`] —
    /// not once per poll, because asking is a subprocess.
    ///
    /// The count is exact, and that it can be is the point. Asserted against the
    /// wall clock it was **flaky** — nine asks where eight were allowed,
    /// passing alone and failing under the full suite, because the throttle is
    /// per elapsed second and three other agents building beside it stretched
    /// two hundred polls over enough time for one more. The clock the wait reads
    /// is now a parameter and the wait's own `rest` drives it one [`STEP`] per
    /// poll, so the answer below is arithmetic: two hundred polls of one
    /// millisecond, asked every thirty, is six.
    #[test]
    fn a_seat_the_backend_cannot_see_does_not_end_a_spawn_whose_agent_is_alive() {
        let alive = Says(Some(true), std::cell::Cell::new(0));
        let dial = util::Dial::new();
        let place = Reads::of(
            std::iter::repeat_with(|| Ok(State::Empty))
                .take(200)
                .chain([Ok(State::Starting), Ok(State::Idle)])
                .collect(),
        );
        assert_eq!(waiting_on(&place, &alive, &Seat::new("w2C:p1"), &dial), Ok(()));
        assert_eq!(alive.1.get(), 6, "once per grace over two hundred polls, and no oftener");
    }

    /// And the other side of it: a spawn that really did fail still fails, and
    /// does not wait out the deadline to say so.
    ///
    /// This is what the fast verdict was for and why it is kept rather than
    /// replaced by patience. Thirty seconds of silence in front of a person who
    /// has just typed `wsp spawn` is its own kind of wrong answer.
    #[test]
    fn an_agent_that_never_started_is_reported_without_waiting_out_the_deadline() {
        let dead = Says(Some(false), std::cell::Cell::new(0));
        let dial = util::Dial::new();
        let place = Reads::of(vec![Ok(State::Empty)]);
        assert_eq!(
            waiting_on(&place, &dead, &Seat::new("w2C:p1"), &dial),
            Err("claude started and then stopped in w2C:p1".into())
        );
        assert_eq!(dead.1.get(), 1, "one question, asked once the grace was up");
        assert!(dial.elapsed() < READY, "waited out the whole deadline to say so");
        assert!(dial.elapsed() >= GRACE, "gave up before a launch has had time to finish");
        // A kind with no runtime to ask is not thereby immortal: the seat has
        // still been empty for longer than a launch takes.
        let mute = Says(None, std::cell::Cell::new(0));
        let place = Reads::of(vec![Ok(State::Empty)]);
        assert!(waiting_on(&place, &mute, &Seat::new("w2C:p1"), &util::Dial::new()).is_err());
    }

    /// One empty reading between two live ones is a gap in what the backend can
    /// see, and nothing is asked about it.
    ///
    /// The cheap half of the rule, and the one that does the most work: a single
    /// dropout costs nothing at all, so the expensive question is only reached by
    /// a seat that has looked empty for two seconds together.
    #[test]
    fn a_single_dropout_between_two_live_readings_is_not_worth_asking_about() {
        let never = Says(Some(false), std::cell::Cell::new(0));
        let place = Reads::of(vec![
            Ok(State::Starting),
            Ok(State::Empty),
            Err(Refusal::Unreachable("socket".into())),
            Ok(State::Starting),
            Ok(State::Idle),
        ]);
        assert_eq!(waiting_on(&place, &never, &Seat::new("w2C:p1"), &util::Dial::new()), Ok(()));
        assert_eq!(never.1.get(), 0, "a subprocess was run for a single blink");
    }

    /// A seat that is gone is not a seat whose agent is quiet, and no amount of
    /// patience will make a closed pane answer.
    #[test]
    fn a_pane_that_has_been_closed_is_said_plainly_and_at_once() {
        let alive = Says(Some(true), std::cell::Cell::new(0));
        let place = Reads::of(vec![Err(Refusal::NoSeat(Seat::new("w2C:p1")))]);
        assert_eq!(
            waiting_on(&place, &alive, &Seat::new("w2C:p1"), &util::Dial::new()),
            Err("w2C:p1 is gone".into())
        );
    }

    /// A backend that takes a work order and then does what the night of
    /// 2026-08-17 did: holds it in the composer until somebody presses return.
    ///
    /// `starts_after` is the number of presses it takes to start a turn —
    /// `Some(0)` is a healthy handover, `None` is the seat nothing rescues, and
    /// `Some(1)` is every failure Ed recovered by hand. The counter is the
    /// assertion that matters twice over: a loop that presses when it did not
    /// need to is typing into somebody's work, and one that presses for ever is
    /// the silence this task was filed about wearing a different face.
    struct Composer {
        starts_after: Option<u32>,
        can_press: bool,
        /// Whether this backend *watched* for the turn and can say it never
        /// started, which is what backend's `agent.prompt` wait answers and what
        /// the port spells [`Refusal::NotTaken`].
        ///
        /// `false` is every backend that cannot, and the composer's silence has
        /// to be found by looking. The two answers describe the same seat and
        /// the handover should reach the same end from both — what differs is
        /// how long it spends finding out, which is what the test below is for.
        watches: bool,
        /// What [`Place::typed`] answers about the prompt: `None` is a backend
        /// that cannot read it, which is every one before `wsp-252`.
        reads: Option<bool>,
        pressed: std::cell::Cell<u32>,
        heard: std::cell::RefCell<Vec<String>>,
    }

    impl Composer {
        fn of(starts_after: Option<u32>, can_press: bool) -> Composer {
            Composer {
                starts_after,
                can_press,
                watches: false,
                reads: None,
                pressed: std::cell::Cell::new(0),
                heard: std::cell::RefCell::new(Vec::new()),
            }
        }

        fn watching(starts_after: Option<u32>) -> Composer {
            Composer { watches: true, ..Composer::of(starts_after, true) }
        }
    }

    impl Place for Composer {
        fn tell(&self, _: &Seat, text: &str) -> crate::place::Result<Delivery> {
            self.heard.borrow_mut().push(text.to_string());
            match self.watches && self.starts_after != Some(0) {
                true => Err(Refusal::NotTaken),
                false => Ok(Delivery::Started),
            }
        }
        fn nudge(&self, _: &Seat) -> crate::place::Result<()> {
            if !self.can_press {
                return Err(Refusal::Unsupported("press submit"));
            }
            self.pressed.set(self.pressed.get() + 1);
            Ok(())
        }
        fn typed(&self, _: &Seat) -> Option<bool> {
            self.reads
        }
        fn state(&self, _: &Seat) -> crate::place::Result<State> {
            Ok(match self.starts_after {
                Some(n) if self.pressed.get() >= n => State::Working,
                // Idle, which is the whole of the defect: the agent is well,
                // it is waiting for input, and what it is waiting on is the
                // work order it was already given.
                _ => State::Idle,
            })
        }
        fn open(&self, _: &Order) -> crate::place::Result<Seat> {
            panic!("a handover does not open seats")
        }
        fn start(&self, _: &Seat, _: &Agent) -> crate::place::Result<()> {
            panic!("the agent is already running")
        }
        fn stop(&self, _: &Seat) -> crate::place::Result<()> {
            panic!("a handover that fails leaves the agent standing")
        }
        fn census(&self) -> crate::place::Result<crate::place::Census> {
            panic!("a handover is about one seat")
        }
        fn watch(&self, _: &mut dyn FnMut(crate::place::Event) -> bool) -> crate::place::Result<()> {
            panic!("a handover does not subscribe")
        }
        fn here(&self) -> Option<Seat> {
            panic!("a handover is about a seat it was handed")
        }
    }

    /// A kind that says its sentence through the backend, which is what
    /// `agent_commands::Claude` does and what makes the port's `tell` the one
    /// under test.
    struct Speaks;

    impl agent_commands::Kind for Speaks {
        fn tell(&self, place: &dyn Place, seat: &Seat, text: &str) -> crate::place::Result<Delivery> {
            place.tell(seat, text)
        }
        fn args(&self, _: &crate::agent_commands::Spawn) -> Vec<String> {
            Vec::new()
        }
        fn tier(&self, _: Option<&str>, _: Option<&str>) -> std::result::Result<(), String> {
            Ok(())
        }
        fn address(
            &self,
            _: &dyn Place,
            _: &crate::agent_commands::Spawn,
        ) -> Option<crate::agent_kind::Address> {
            None
        }
        fn running(&self, _: &crate::agent_commands::Spawn) -> Option<bool> {
            None
        }
        fn ran(&self, _: &str, _: &str, _: i64) -> Option<crate::agent_kind::Ran> {
            None
        }
    }

    fn handing_over(place: &Composer, clock: &util::Dial) -> Result<(), String> {
        let seat = Seat::new("w3M:p1");
        let spawn = crate::agent_commands::Spawn {
            full: false,
            subagents: false, packet: false,
            name: "robustness-035",
            seat: &seat,
            model: None,
            effort: None,
            order: None,
            resume: None,
            brief: None,
            profile: None,
        };
        // The retry fields come from `retrying` because this test is about a
        // single attempt: a literal here would have to be updated every time the
        // retry's numbers move, for a wait that never reads them.
        let wait = Patience { ready: READY, taken: TAKEN, nudges: PRESSES, poll: STEP, gone: GRACE, clock, ..retrying(clock) };
        hand_over(place, &Speaks, &spawn, "you have been claimed onto robustness-035", &wait)
    }

    /// The orders door on an open store, as the daemon's own process has it.
    struct OpenDoor(wsp_server::SharedStore);

    impl FirstOrders for OpenDoor {
        fn send(&self, seat: &wsp_store_contract::SeatId, text: &str) -> Result<wsp_store_contract::OrderId, crate::orders::Error> {
            let cmd = wsp_store_contract::Command::OrderSend { to: seat.clone(), text: text.to_string(), first: true };
            crate::orders::send_in(&self.0, cmd, &crate::orders::tests::ed())
        }
        fn answer(&self, id: &wsp_store_contract::OrderId, wait: Duration) -> Result<Option<wsp_store_contract::Order>, crate::orders::Error> {
            crate::orders::answer_in(&self.0, id, wait)
        }
    }

    /// The daemon's delivery worker on `db`, asking through `ask`, until the
    /// flag is set and the head moves.
    fn delivering(
        db: &wsp_server::SharedStore,
        ask: Box<crate::deliver::Ask>,
    ) -> (std::thread::JoinHandle<()>, std::sync::Arc<std::sync::atomic::AtomicBool>) {
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = stop.clone();
        let worker = crate::deliver::Worker::new(db.clone(), "wsp", ask);
        (std::thread::spawn(move || worker.run(&flag)), stop)
    }

    /// A spawn's wait on its first order under the store, long enough for
    /// nothing in these tests to run it out.
    fn stored_wait() -> Patience<'static> {
        Patience { ready: Duration::from_secs(30), taken: Duration::ZERO, poll: Duration::from_millis(10), ..Patience::default() }
    }

    /// **Under `WSP_ORDERS=store` the first order is one order in the store,
    /// acknowledged, and the seat was asked under its id** (wsp-126). The seat
    /// is not in the store when the spawn first sends (the fold mirrors it a
    /// moment after `seat.started`), so the send waits for it; the worker then
    /// types the order once under the machine's id and the spawn hears it
    /// acknowledged. Nothing is owed in a file.
    #[test]
    fn under_store_an_acked_first_order_is_one_acknowledged_order_under_the_id_the_seat_was_asked() {
        crate::install_db();
        use wsp_store_contract::{OrderState, SeatId, SeatState};
        let env = util::isolated("spawn-first-stored");
        let store = Store::open();
        let db = crate::orders::tests::db(&env.state().join("db"), wsp_server::Mode::Owned);
        let asked = std::sync::Arc::new(std::sync::Mutex::new(Vec::<(String, String, String)>::new()));
        let heard = asked.clone();
        let (worker, stop) = delivering(
            &db,
            Box::new(move |seat, id, text| {
                heard.lock().unwrap().push((seat.0.clone(), id.0.clone(), text.to_string()));
                Ok(Delivery::Acked)
            }),
        );
        let later = db.clone();
        let fold = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            crate::orders::tests::seat(&later, "cpd-81", SeatState::Started);
        });

        let said = order_stored(&Seat::new("cpd-81"), "claude", "your work", &stored_wait(), &OpenDoor(db.clone()));
        fold.join().unwrap();
        stop.store(true, std::sync::atomic::Ordering::SeqCst);
        crate::orders::tests::seat(&db, "cpd-81", SeatState::Working);
        worker.join().unwrap();

        assert_eq!(said, Ok(()));
        let orders = crate::orders::orders_of_in(&db, &SeatId("cpd-81".into()), &[]).unwrap();
        assert_eq!(orders.len(), 1, "one order: {orders:?}");
        assert_eq!((orders[0].state, orders[0].first), (OrderState::Acknowledged, true));
        assert_eq!(
            *asked.lock().unwrap(),
            [("cpd-81".to_string(), orders[0].id.0.clone(), "your work".to_string())],
            "asked once, under the store's id"
        );
        assert!(!store.state_file("first-orders.json").exists(), "nothing owed in a file");
    }

    /// **A first order the seat refused is delivered again by the worker once
    /// the seat reads idle**, under the same id, and the spawn hears it
    /// acknowledged; one refused to the cap is `failed`, which the spawn says
    /// as `order not received` (wsp-126).
    #[test]
    fn under_store_a_refused_first_order_is_delivered_at_idle_and_one_refused_to_the_cap_is_failed() {
        crate::install_db();
        use crate::place::Refusal as Said;
        use wsp_store_contract::{OrderState, SeatId, SeatState};
        let env = util::isolated("spawn-first-refused");
        let db = crate::orders::tests::db(&env.state().join("db"), wsp_server::Mode::Owned);
        crate::orders::tests::seat(&db, "cpd-82", SeatState::Started);
        let asked = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let (heard, busy) = (asked.clone(), db.clone());
        let (worker, stop) = delivering(
            &db,
            Box::new(move |_seat, id, _text| {
                let mut a = heard.lock().unwrap();
                a.push(id.0.clone());
                if a.len() == 1 {
                    // The seat began something else: it reads working, and
                    // the order waits for its idle.
                    crate::orders::tests::seat(&busy, "cpd-82", SeatState::Working);
                    return Err(Said::Failed("the prompt did not take it".into()));
                }
                Ok(Delivery::Acked)
            }),
        );
        let (watch, seen) = (db.clone(), asked.clone());
        let idle = std::thread::spawn(move || {
            let to = SeatId("cpd-82".into());
            let end = Instant::now() + Duration::from_secs(20);
            loop {
                let o = crate::orders::orders_of_in(&watch, &to, &[]).unwrap();
                if o.first().is_some_and(|o| o.state == OrderState::Queued && o.attempts == 1) {
                    std::thread::sleep(Duration::from_millis(100));
                    let asks = seen.lock().unwrap().len();
                    crate::orders::tests::seat(&watch, "cpd-82", SeatState::Idle);
                    return asks;
                }
                assert!(Instant::now() < end, "never queued again: {o:?}");
                std::thread::sleep(Duration::from_millis(10));
            }
        });

        let said = order_stored(&Seat::new("cpd-82"), "claude", "your work", &stored_wait(), &OpenDoor(db.clone()));
        assert_eq!(idle.join().unwrap(), 1, "not asked again while the seat reads working");
        assert_eq!(said, Ok(()));
        let orders = crate::orders::orders_of_in(&db, &SeatId("cpd-82".into()), &[]).unwrap();
        assert_eq!(orders.len(), 1);
        assert_eq!((orders[0].state, orders[0].attempts), (OrderState::Acknowledged, 1));
        assert_eq!(*asked.lock().unwrap(), [orders[0].id.0.clone(), orders[0].id.0.clone()], "the same id twice");

        // Refused at every attempt: `failed` at the machine's cap.
        crate::orders::tests::seat(&db, "cpd-83", SeatState::Started);
        stop.store(true, std::sync::atomic::Ordering::SeqCst);
        crate::orders::tests::seat(&db, "cpd-82", SeatState::Working);
        worker.join().unwrap();
        let (worker, stop) = delivering(&db, Box::new(|_, _, _| Err(Said::Failed("no".into()))));
        let said = order_stored(&Seat::new("cpd-83"), "claude", "your work", &stored_wait(), &OpenDoor(db.clone()));
        stop.store(true, std::sync::atomic::Ordering::SeqCst);
        crate::orders::tests::seat(&db, "cpd-83", SeatState::Working);
        worker.join().unwrap();
        match said {
            Err(Unordered::Refused(why)) => assert!(why.starts_with("order not received") && why.contains("3 attempts"), "{why}"),
            other => panic!("{other:?}"),
        }
        let failed = crate::orders::orders_of_in(&db, &SeatId("cpd-83".into()), &[OrderState::Failed]).unwrap();
        assert_eq!(failed.len(), 1, "failed at the cap");
    }

    /// A reseat under `WSP_ORDERS=store`, its handover going through `db`: the
    /// seat the successor opens (`w9:p2`) is in the store when the order goes
    /// (`ask` answers for the delivery worker), and the rotation's own path
    /// runs ([`rotate_through`], as [`reseat_on`] does).
    fn reseated_under_store(
        tag: &str,
        ask: Box<crate::deliver::Ask>,
    ) -> (i32, wsp_server::SharedStore, Seats, Store, Vec<u8>, util::Isolated) {
        crate::install_db();
        let (env, store) = vacated_seat(tag, "opus", "high");
        let sock = env.path("backend.sock");
        backend_stand_in(&sock, 24, successor_pane());
        std::env::set_var("WSP_BACKEND_SOCKET_PATH", &sock);
        std::env::set_var("WSP_HOST", "manager");
        std::env::set_var("WSP_ORDERS", "store");
        let db = crate::orders::tests::db(&env.state().join("db"), wsp_server::Mode::Owned);
        crate::orders::tests::seat(&db, "w9:p2", wsp_store_contract::SeatState::Started);
        let (worker, stop) = delivering(&db, ask);
        let place = Seats::of(vec![Ok(State::Idle)]);
        // A kind that is told its order: one that takes it in argv (claude)
        // never reaches the orders door, here or in a spawn.
        let mut rec = store.governors()["core"].clone();
        rec["last"]["kind"] = json!("codex");
        store.set_governor("core", rec);
        let before = governors_bytes(&store);
        let args = reseat_args(&store.governors(), "core");
        let code = rotate_through(&place, &store, &args, &stored_wait(), &|_| Ok(()), Hand::Vacant, &OpenDoor(db.clone()));
        stop.store(true, std::sync::atomic::Ordering::SeqCst);
        crate::orders::tests::seat(&db, "w9:p2", wsp_store_contract::SeatState::Working);
        worker.join().unwrap();
        std::env::remove_var("WSP_ORDERS");
        stop_being_a_seat();
        (code, db, place, store, before, env)
    }

    /// **Under `WSP_ORDERS=store` a rotation's handover is one order in the
    /// store, acknowledged, under the id the seat was asked under** (wsp-762):
    /// not the manager's `seat.spawn` carrying it, and not a `confirm_turn`.
    #[test]
    fn under_store_a_rotations_acked_handover_is_one_acknowledged_order_under_the_id_the_seat_was_asked() {
        use wsp_store_contract::{OrderState, SeatId};
        let asked = std::sync::Arc::new(std::sync::Mutex::new(Vec::<(String, String)>::new()));
        let heard = asked.clone();
        let (code, db, place, _store, _before, _env) = reseated_under_store(
            "rotate-stored-acked",
            Box::new(move |seat, id, _text| {
                heard.lock().unwrap().push((seat.0.clone(), id.0.clone()));
                Ok(Delivery::Acked)
            }),
        );
        assert_eq!(code, 0, "the handover was taken");
        assert_eq!(place.started.get(), 1, "one successor, started with no order in the start");
        assert!(place.told.borrow().is_empty(), "nothing typed by the rotation itself: {:?}", place.told.borrow());
        let orders = crate::orders::orders_of_in(&db, &SeatId("w9:p2".into()), &[]).unwrap();
        assert_eq!(orders.len(), 1, "one order: {orders:?}");
        assert_eq!((orders[0].state, orders[0].first), (OrderState::Acknowledged, true));
        assert_eq!(*asked.lock().unwrap(), [("w9:p2".to_string(), orders[0].id.0.clone())], "asked once, under the store's id");
    }

    /// **A handover order that fails is said as not taken, and the seat is put
    /// back as a rotation does** (wsp-762): the order is `failed` at the cap,
    /// the pane the successor was in is closed, and the record is as it was.
    #[test]
    fn under_store_a_rotations_failed_handover_is_not_taken_and_the_seat_is_put_back() {
        use crate::place::Refusal as Said;
        use wsp_store_contract::{OrderState, SeatId};
        let (code, db, place, store, before, _env) =
            reseated_under_store("rotate-stored-failed", Box::new(|_, _, _| Err(Said::Failed("no".into()))));
        assert_eq!(code, 1, "the handover was not taken");
        let failed = crate::orders::orders_of_in(&db, &SeatId("w9:p2".into()), &[OrderState::Failed]).unwrap();
        assert_eq!(failed.len(), 1, "failed at the cap");
        assert_eq!(place.stopped.get(), 1, "the pane it opened is closed again");
        let mut rec = store.governors()["core"].clone();
        let why = rec.as_object_mut().and_then(|o| {
            o.remove("reseating_failed");
            o.remove("reseat_why")
        });
        assert!(why.as_ref().and_then(Value::as_str).is_some_and(|w| w.contains("order not received") && w.contains("failed after 3 attempts")), "{why:?}");
        let was: Value = serde_json::from_slice(&before).unwrap();
        assert_eq!(rec, was["core"], "and nothing else on the seat moved");
    }

    /// **Where the order is, said where it can be read** (`wsp-252`). Ten
    /// spawns in a day were reported as "either sitting unsent or dropped",
    /// and every one looked at was sitting there; the repair named the task,
    /// which for a verifier is the member's holder and not the pane holding
    /// the order. A backend that reads its prompt answers both now, and the
    /// rescue does not resend an order that is still in the prompt, which
    /// would leave it there twice.
    #[test]
    fn an_order_left_in_a_readable_prompt_is_reported_as_typed_and_not_resent() {
        let seat = Seat::new("w3M:p1");
        let place = Composer { reads: Some(true), ..Composer::of(None, true) };
        let e = handing_over(&place, &util::Dial::new()).unwrap_err();
        assert!(e.starts_with("typed into w3M:p1 and not submitted"), "{e}");
        assert!(repair_line(&place, &seat).starts_with("a return in w3M:p1"), "{}", repair_line(&place, &seat));

        let dial = util::Dial::new();
        let spawn = crate::agent_commands::Spawn {
            full: false,
            subagents: false, packet: false,
            name: "robustness-035",
            seat: &seat,
            model: None,
            effort: None,
            order: None,
            resume: None,
            brief: None,
            profile: None,
        };
        let wait = Patience { ready: READY, taken: TAKEN, nudges: PRESSES, poll: STEP, gone: GRACE, clock: &dial, ..retrying(&dial) };
        let place = Composer { reads: Some(true), ..Composer::of(None, true) };
        assert!(confirm_turn(&place, &Speaks, &spawn, "the order", &wait).is_err());
        assert_eq!(place.heard.borrow().len(), 1, "typed once, and not again behind itself");

        let dropped = Composer { reads: Some(false), ..Composer::of(None, true) };
        let e = handing_over(&dropped, &util::Dial::new()).unwrap_err();
        assert!(e.ends_with("its prompt is empty: the work order was dropped"), "{e}");
        assert!(repair_line(&dropped, &seat).contains("`wsp tell w3M:p1 -`"), "the pane, not the task");
    }

    /// A backend whose host has events (`WSP_HOST=manager`), scripted: what
    /// each `seat.spawn` with its first order is heard to come to, and what
    /// each later wait hears. Every reading a poll would take (`state`, the
    /// prompt off the screen) is counted, and a `tell` or plain `start` is a
    /// failure: under a manager the order rides the spawn.
    struct Hears {
        starts: std::cell::RefCell<std::collections::VecDeque<crate::place::Result<crate::place::Heard>>>,
        later: std::cell::RefCell<std::collections::VecDeque<crate::place::Result<crate::place::Heard>>>,
        sent: std::cell::RefCell<Vec<(Option<crate::place::Key>, crate::place::FirstOrder)>>,
        polls: std::cell::Cell<u32>,
        pressed: std::cell::Cell<u32>,
    }

    impl Hears {
        fn of(starts: Vec<crate::place::Result<crate::place::Heard>>, later: Vec<crate::place::Result<crate::place::Heard>>) -> Hears {
            Hears {
                starts: std::cell::RefCell::new(starts.into()),
                later: std::cell::RefCell::new(later.into()),
                sent: std::cell::RefCell::new(Vec::new()),
                polls: std::cell::Cell::new(0),
                pressed: std::cell::Cell::new(0),
            }
        }
    }

    impl Place for Hears {
        fn start_ordered(
            &self,
            _: &Seat,
            agent: &Agent,
            order: &crate::place::FirstOrder,
            _: Duration,
        ) -> Option<crate::place::Result<crate::place::Heard>> {
            self.sent.borrow_mut().push((agent.key.clone(), order.clone()));
            Some(self.starts.borrow_mut().pop_front().expect("a start the script did not expect"))
        }
        fn await_order(&self, _: &Seat, _: &crate::place::OrderId, _: Duration) -> Option<crate::place::Result<crate::place::Heard>> {
            Some(self.later.borrow_mut().pop_front().unwrap_or(Ok(crate::place::Heard::Unanswered)))
        }
        fn nudge(&self, _: &Seat) -> crate::place::Result<()> {
            self.pressed.set(self.pressed.get() + 1);
            Ok(())
        }
        fn typed(&self, _: &Seat) -> Option<bool> {
            self.polls.set(self.polls.get() + 1);
            None
        }
        fn state(&self, _: &Seat) -> crate::place::Result<State> {
            self.polls.set(self.polls.get() + 1);
            Ok(State::Idle)
        }
        fn tell(&self, _: &Seat, _: &str) -> crate::place::Result<Delivery> {
            panic!("under a manager the work order goes in seat.spawn, not a later tell")
        }
        fn start(&self, _: &Seat, _: &Agent) -> crate::place::Result<()> {
            panic!("under a manager the start carries its order")
        }
        fn open(&self, _: &Order) -> crate::place::Result<Seat> {
            panic!("the seat is open")
        }
        fn stop(&self, _: &Seat) -> crate::place::Result<()> {
            panic!("a spawn that fails leaves the seat standing")
        }
        fn census(&self) -> crate::place::Result<crate::place::Census> {
            panic!("a spawn is about one seat")
        }
        fn watch(&self, _: &mut dyn FnMut(crate::place::Event) -> bool) -> crate::place::Result<()> {
            panic!("the host's subscription is its own")
        }
        fn here(&self) -> Option<Seat> {
            None
        }
    }

    fn ordering(place: &dyn Place, dial: &util::Dial) -> Option<Result<(), Unordered>> {
        let seat = Seat::new("cpd-26");
        let spawn = crate::agent_commands::Spawn {
            full: false,
            subagents: false,
            packet: false,
            name: "wsp-026",
            seat: &seat,
            model: None,
            effort: None,
            order: None,
            resume: None,
            brief: None,
            profile: None,
        };
        let key = crate::place::Key { row: crate::place::RowId("wsp-026".into()), attempt: 0 };
        let agent = Agent { kind: "claude".into(), name: "wsp-026".into(), args: vec![], key: Some(key) };
        start_ordered(place, &spawn, &agent, "claude", "the work order", &retrying(dial))
    }

    /// Under `manager` the spawn is one message and two events: the order goes
    /// in `seat.spawn`, `order.acked` is heard, and nothing reads the seat's
    /// state or its screen, nor waits on the clock (4.3).
    #[test]
    fn under_a_manager_the_order_rides_the_spawn_and_its_ack_is_heard_without_a_poll() {
        use crate::place::Heard;
        let dial = util::Dial::new();
        let place = Hears::of(vec![Ok(Heard::Acked)], vec![]);
        assert_eq!(ordering(&place, &dial), Some(Ok(())));
        let sent = place.sent.borrow();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].1.text, "the work order", "the work order is the spawn's first order");
        assert!(sent[0].1.order.0.starts_with("cpd-26-first-"), "{:?}", sent[0].1.order);
        assert_eq!(place.polls.get(), 0, "no state poll and no screen read");
        assert_eq!(place.pressed.get(), 0);
        assert_eq!(dial.elapsed(), Duration::ZERO, "nothing slept");

        // The in-process host has no events: nothing is started, and the
        // caller goes the old way.
        let old = Composer::of(Some(0), true);
        assert_eq!(ordering(&old, &dial), None);
        assert!(old.heard.borrow().is_empty());
    }

    /// A refusal is said, worded, at once: the order's (`order.refused`),
    /// the seat's (`seat.refused`, retried under the next attempt's key and
    /// then said), and a silent manager's (said, never retried).
    #[test]
    fn a_refused_or_silent_spawn_under_a_manager_is_reported_not_hung() {
        use crate::place::Heard;
        let dial = util::Dial::new();

        let place = Hears::of(vec![Ok(Heard::Refused("cpd-26: busy".into()))], vec![]);
        match ordering(&place, &dial) {
            Some(Err(Unordered::Refused(e))) => assert!(e.contains("did not take the work order: cpd-26: busy"), "{e}"),
            other => panic!("{other:?}"),
        }
        assert_eq!((place.polls.get(), place.pressed.get()), (0, 0), "a refusal is not pressed at");

        let refused = || Err(Refusal::Backend("the manager refused seat cpd-26: Full 4 seats run here".into()));
        let place = Hears::of(vec![refused(), refused(), refused()], vec![]);
        match ordering(&place, &dial) {
            Some(Err(Unordered::Denied(e))) => assert!(e.contains("refused seat cpd-26"), "{e}"),
            other => panic!("{other:?}"),
        }
        let attempts: Vec<u32> = place.sent.borrow().iter().map(|(k, _)| k.as_ref().unwrap().attempt).collect();
        assert_eq!(attempts, [0, 1, 2], "each retry is the next attempt's key");
        let ids: std::collections::BTreeSet<String> = place.sent.borrow().iter().map(|(_, o)| o.order.0.clone()).collect();
        assert_eq!(ids.len(), 3, "and each start a new order, never the last one's answer");
        assert_eq!(place.polls.get(), 0);

        let silent = Hears::of(vec![Err(Refusal::Unreachable("host silent: the manager at 127.0.0.1:1 did not answer".into()))], vec![]);
        match ordering(&silent, &dial) {
            Some(Err(Unordered::Start(e))) => assert!(e.starts_with("host silent"), "{e}"),
            other => panic!("{other:?}"),
        }
        assert_eq!(silent.sent.borrow().len(), 1, "a silent host is said, not retried");

        // wsp-063: refused as a key that already ran, and again under that
        // same key: said once with the key, and not sent a third time.
        let ran = || Err(Refusal::Backend("the manager refused seat cpd-26: Duplicate key cpd-26/0 already ran seat cpd-26 (epoch 1), which has stopped".into()));
        let place = Hears::of(vec![ran(), ran(), Ok(Heard::Acked)], vec![]);
        match ordering(&place, &dial) {
            Some(Err(Unordered::Denied(e))) => assert!(e.contains("refused again under key cpd-26/0, so it was not tried again"), "{e}"),
            other => panic!("{other:?}"),
        }
        assert_eq!(place.sent.borrow().len(), 2, "the same key refused twice is not sent a third time");
    }

    /// No answer is the patience running out, kept from `hand_over`: submit is
    /// pressed `nudges` times, each followed by `taken` of listening, and an ack
    /// heard after a press is a turn taken. Never a poll.
    #[test]
    fn an_unanswered_order_under_a_manager_is_pressed_then_said_as_no_ack() {
        use crate::place::Heard;
        let dial = util::Dial::new();
        let place = Hears::of(vec![Ok(Heard::Unanswered)], vec![Ok(Heard::Unanswered), Ok(Heard::Unanswered)]);
        match ordering(&place, &dial) {
            Some(Err(Unordered::Unanswered(e))) => {
                assert!(e.contains("no order.acked came for its work order"), "{e}");
                assert!(e.contains("the manager holds it"), "{e}");
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(place.pressed.get(), PRESSES);
        assert_eq!(place.polls.get(), 0);

        let place = Hears::of(vec![Ok(Heard::Unanswered)], vec![Ok(Heard::Acked)]);
        assert_eq!(ordering(&place, &dial), Some(Ok(())));
        assert_eq!(place.pressed.get(), 1, "one press, then the ack");
        assert_eq!(place.polls.get(), 0);
    }

    /// The manager gone after `seat.started` and before `order.acked`
    /// (wsp-033): the host says the order unanswered, not the start failed, and
    /// a later wait that cannot reach the manager is the order unconfirmed —
    /// `Unanswered`, which keeps the seat and the claim and owes nothing —
    /// never `Start`, "did not start", and never a second spawn.
    #[test]
    fn a_manager_lost_after_seat_started_leaves_the_order_unconfirmed_not_the_seat_unstarted() {
        use crate::place::Heard;
        let dial = util::Dial::new();
        let silent = || Err(Refusal::Unreachable("host silent: the manager at 127.0.0.1:1 did not answer".into()));
        let place = Hears::of(vec![Ok(Heard::Unanswered)], vec![silent()]);
        match ordering(&place, &dial) {
            Some(Err(Unordered::Unanswered(e))) => {
                assert!(e.contains("cpd-26's work order went unheard"), "{e}");
                assert!(e.contains("host silent"), "{e}");
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(place.sent.borrow().len(), 1, "a started seat is not spawned again");
        assert_eq!(place.polls.get(), 0);
    }

    /// The healthy handover, and the assertion is that nothing else happens: an
    /// agent that starts a turn is not typed at, and the sentence is not paid
    /// for twice.
    #[test]
    fn a_work_order_the_agent_starts_on_is_not_pressed_again() {
        let place = Composer::of(Some(0), true);
        let dial = util::Dial::new();
        assert_eq!(handing_over(&place, &dial), Ok(()));
        assert_eq!(place.pressed.get(), 0, "return was pressed at an agent already working");
        assert_eq!(place.heard.borrow().len(), 1, "the work order was sent more than once");
        assert_eq!(dial.elapsed(), Duration::ZERO, "a spawn that went well waited for it");
    }

    /// **The failure this task is named for, and the recovery that closes it.**
    ///
    /// The sentence arrives, the submit is swallowed, the agent sits idle in
    /// front of it. One press starts the turn — which is exactly what
    /// `backend agent send-keys <pane> enter` did by hand, four times in one
    /// burst on 2026-08-17.
    ///
    /// The second assertion is the one that would be easy to lose: the retry is
    /// a *submit* and never a second `tell`. Sending the work order again would
    /// leave two copies of it in the composer, and the agent would read the
    /// duplicate as something it had been told twice.
    #[test]
    fn a_work_order_left_sitting_in_the_composer_is_submitted_again() {
        let place = Composer::of(Some(1), true);
        let dial = util::Dial::new();
        assert_eq!(handing_over(&place, &dial), Ok(()));
        assert_eq!(place.pressed.get(), 1, "one press was enough by hand and should be here");
        assert_eq!(place.heard.borrow().len(), 1, "the work order was sent twice over");
        assert_eq!(dial.elapsed(), TAKEN, "one window of patience before pressing, and one only");
    }

    /// And when nothing rescues it, the spawn fails and says so.
    ///
    /// A claimed task in front of an idle agent is what this used to report as
    /// success, so the assertion is on the `Err` rather than on the recovery:
    /// the caller prints it, exits non-zero, and an unattended queue learns that
    /// nothing has started. The press count is bounded arithmetic — three
    /// windows and two presses — because a loop that goes on pressing is the
    /// same silence with more typing in it.
    ///
    /// The wording is asserted on too, because it is the deliverable of
    /// agent-009: the message names both places the order can be rather than
    /// asserting one. "Sitting in w3M:p1 unsent" was printed about a composer
    /// that was empty when somebody looked three seconds later, twice more that
    /// week; a reader acting on the assertion would go digging for text that is
    /// not there instead of sending the order again.
    #[test]
    fn an_agent_that_never_takes_the_work_order_fails_the_spawn_rather_than_reporting_one() {
        let place = Composer::of(None, true);
        let dial = util::Dial::new();
        assert_eq!(
            handing_over(&place, &dial),
            Err("no turn started in w3M:p1: the work order went to the pane, and \
                 is either sitting unsent or was dropped — wsp cannot see which"
                .into())
        );
        assert_eq!(place.pressed.get(), PRESSES, "the press loop is not bounded");
        assert_eq!(dial.elapsed(), TAKEN * (PRESSES + 1), "the wait is not bounded either");
    }

    /// A backend with nothing to press does not get pressed, and the spawn
    /// still fails.
    ///
    /// The second instance from the same night: `wsp spawn --on` into a session
    /// that was never logged in reported every line of success it has. There is
    /// no keystroke that fixes that one, and the point of the answer is that the
    /// caller stops rather than that it recovers — a turn that has not started
    /// is a spawn that has not happened, whatever the backend can or cannot do
    /// about it.
    #[test]
    fn a_backend_with_nothing_to_press_says_the_turn_never_started() {
        let place = Composer::of(None, false);
        let dial = util::Dial::new();
        assert_eq!(
            handing_over(&place, &dial),
            Err("w3M:p1 took the work order and started nothing".into())
        );
        assert_eq!(place.pressed.get(), 0, "something was pressed on a backend with no keys");
        assert_eq!(dial.elapsed(), TAKEN, "a backend that cannot be pressed was waited on twice");
    }

    /// **A backend that watched the turn never start is believed rather than
    /// polled, and it reaches the same end.**
    ///
    /// backend's `agent.prompt` now holds its reply until the agent's status moves
    /// and refuses when it does not, so the five seconds this used to spend
    /// discovering that were being spent twice — once by the server, then again
    /// by wsp asking a question it had just been answered. The submit is pressed
    /// at once instead, and the clock is the assertion: nothing is waited for
    /// before the press, and what is waited for after it is the rescue.
    ///
    /// The recovery itself is untouched, and that is the point of pairing this
    /// with the test above rather than replacing it. backend can say a prompt was
    /// delivered and the agent unmoved; it cannot say why, and a folder-trust
    /// modal holding the keyboard looks from its side exactly like a composer
    /// that was not ready. Only one of those is a thing a keystroke fixes, so
    /// the keystroke stays.
    #[test]
    fn a_backend_that_says_the_turn_never_started_is_not_asked_again_before_pressing() {
        let place = Composer::watching(Some(1));
        let dial = util::Dial::new();
        assert_eq!(handing_over(&place, &dial), Ok(()));
        assert_eq!(place.pressed.get(), 1, "the work order still needed its submit");
        assert_eq!(place.heard.borrow().len(), 1, "the work order was sent more than once");
        assert_eq!(dial.elapsed(), Duration::ZERO, "wsp waited for what it had already been told");
    }

    /// The same backend on a healthy handover: `Ok` from something that watched
    /// is a turn that started, and it costs one look and no waiting.
    #[test]
    fn a_handover_a_backend_confirmed_itself_costs_no_waiting() {
        let place = Composer::watching(Some(0));
        let dial = util::Dial::new();
        assert_eq!(handing_over(&place, &dial), Ok(()));
        assert_eq!(place.pressed.get(), 0, "return was pressed at an agent already working");
        assert_eq!(dial.elapsed(), Duration::ZERO, "a spawn that went well waited for it");
    }

    /// A watching backend whose agent nothing rescues still fails, and the
    /// bound is the presses rather than the answer that started it.
    #[test]
    fn a_turn_no_submit_starts_fails_the_spawn_whoever_noticed_first() {
        let place = Composer::watching(None);
        let dial = util::Dial::new();
        assert_eq!(
            handing_over(&place, &dial),
            Err("no turn started in w3M:p1: the work order went to the pane, and \
                 is either sitting unsent or was dropped — wsp cannot see which"
                .into())
        );
        assert_eq!(place.pressed.get(), PRESSES, "the press loop is not bounded");
        assert_eq!(dial.elapsed(), TAKEN * PRESSES, "the look it was spared was not spared");
    }

    /// A backend that only remembers what it was asked to open.
    struct Opens(std::cell::RefCell<Vec<Order>>);

    impl Place for Opens {
        fn open(&self, order: &Order) -> crate::place::Result<Seat> {
            self.0.borrow_mut().push(order.clone());
            Ok(Seat::new("w9:p1"))
        }
        fn stop(&self, _: &Seat) -> crate::place::Result<()> {
            panic!("spawn does not end seats")
        }
        fn start(&self, _: &Seat, _: &Agent) -> crate::place::Result<()> {
            panic!("no agent was asked for")
        }
        fn tell(&self, _: &Seat, _: &str) -> crate::place::Result<Delivery> {
            panic!("no agent was asked for")
        }
        fn state(&self, _: &Seat) -> crate::place::Result<State> {
            panic!("spawn does not ask how the work is going")
        }
        fn census(&self) -> crate::place::Result<crate::place::Census> {
            panic!("spawn is about one seat")
        }
        fn watch(&self, _: &mut dyn FnMut(crate::place::Event) -> bool) -> crate::place::Result<()> {
            panic!("spawn does not wait for anything")
        }
        fn here(&self) -> Option<Seat> {
            panic!("spawn opens a seat rather than asking which one it is in")
        }
    }

    thread_local! {
        pub(super) static QUICK: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }

    /// Spawn with nothing to wait for; undone when the guard drops.
    struct Quick;

    fn quick() -> Quick {
        QUICK.with(|q| q.set(true));
        Quick
    }

    impl Drop for Quick {
        fn drop(&mut self) {
            QUICK.with(|q| q.set(false));
        }
    }

    /// A seat for a kind that is told its order (`wsp-420`): the first
    /// `drops` sends arrive and start nothing, the way cpd-3100's did, and
    /// until `ready` is set the agent has not drawn its prompt, the way
    /// cpd-3135's had not.
    struct Dropping {
        drops: u32,
        ready: std::cell::Cell<bool>,
        typed: Option<bool>,
        heard: std::cell::RefCell<Vec<String>>,
    }

    impl Dropping {
        fn new(drops: u32, ready: bool, typed: Option<bool>) -> Dropping {
            Dropping { drops, ready: ready.into(), typed, heard: Default::default() }
        }
        fn took(&self) -> bool {
            self.heard.borrow().len() as u32 > self.drops
        }
    }

    impl Place for Dropping {
        fn open(&self, _: &Order) -> crate::place::Result<Seat> {
            Ok(Seat::new("w9:p1"))
        }
        fn start(&self, _: &Seat, _: &Agent) -> crate::place::Result<()> {
            Ok(())
        }
        fn state(&self, _: &Seat) -> crate::place::Result<State> {
            Ok(match (self.ready.get(), self.took()) {
                (false, _) => State::Starting,
                (true, true) => State::Working,
                (true, false) => State::Idle,
            })
        }
        fn typed(&self, _: &Seat) -> Option<bool> {
            self.typed
        }
        fn nudge(&self, _: &Seat) -> crate::place::Result<()> {
            Ok(())
        }
        fn stop(&self, _: &Seat) -> crate::place::Result<()> {
            Ok(())
        }
        fn tell(&self, _: &Seat, text: &str) -> crate::place::Result<Delivery> {
            self.heard.borrow_mut().push(text.to_string());
            Ok(Delivery::Unconfirmed)
        }
        fn census(&self) -> crate::place::Result<crate::place::Census> {
            Ok(crate::place::Census::heard("", Vec::new()))
        }
        fn watch(&self, _: &mut dyn FnMut(crate::place::Event) -> bool) -> crate::place::Result<()> {
            panic!("spawn does not wait for anything")
        }
        fn here(&self) -> Option<Seat> {
            panic!("spawn opens a seat rather than asking which one it is in")
        }
    }

    /// The repair tick's view of the same seat, and nothing else of it.
    struct Beside<'a>(&'a Dropping);

    impl crate::cycle::Seats for Beside<'_> {
        fn state(&self, seat: &str) -> Option<State> {
            self.0.state(&Seat::new(seat)).ok()
        }
        fn typed(&self, seat: &str) -> Option<bool> {
            self.0.typed(&Seat::new(seat))
        }
        fn resend(&self, seat: &str, text: &str) -> Option<crate::place::Result<Delivery>> {
            Some(self.0.tell(&Seat::new(seat), text))
        }
    }

    fn claimed_row(tag: &str) -> Store {
        std::env::remove_var("WSP_BACKEND_PANE_ID");
        std::env::remove_var("WSP_BACKEND_WORKSPACE_ID");
        let store = seat(tag);
        rooted(&store, "core");
        let mut t = crate::model::Task::new("a member", "t-1");
        t.project = Some("core".into());
        store.save_task(&t).unwrap();
        store
    }

    fn owed_after(place: &Dropping, tag: &str) -> (i32, Store) {
        let store = claimed_row(tag);
        let flags = [("agent", "true"), ("kind", "codex"), ("no-tree", "true")];
        let code = place_work(place, &store, &Args::synth("spawn", &["t-1"], &flags));
        (code, store)
    }

    /// `wsp-420`, cpd-3100: the order is dropped and the spawn sends it again.
    /// One send that is taken is a spawn that succeeded; two that are dropped
    /// leave it failed, and the spawn never sends a third.
    #[test]
    fn a_spawn_whose_first_order_is_dropped_sends_it_again_once() {
        crate::cycle::install_seats(&crate::cmd_spawn::Fleet);
        let _guard = no_backend();
        let _quick = quick();
        let place = Dropping::new(1, true, Some(false));
        let (code, _store) = owed_after(&place, "dropped-once");
        assert_eq!(code, 0, "the resend started a turn");
        assert_eq!(place.heard.borrow().len(), 2, "sent again once");

        let place = Dropping::new(5, true, Some(false));
        let (code, _store) = owed_after(&place, "dropped-twice");
        assert_eq!(code, 1);
        assert_eq!(place.heard.borrow().len(), 2, "never a third in the spawn");
    }

    /// A backend that remembers what it was asked to open and what it was asked
    /// to start, and answers ready.
    struct Started(std::cell::RefCell<Vec<Agent>>, std::cell::RefCell<Vec<Order>>);

    impl Place for Started {
        fn open(&self, order: &Order) -> crate::place::Result<Seat> {
            self.1.borrow_mut().push(order.clone());
            Ok(Seat::new("w9:p1"))
        }
        fn start(&self, _: &Seat, agent: &Agent) -> crate::place::Result<()> {
            self.0.borrow_mut().push(agent.clone());
            Ok(())
        }
        fn state(&self, _: &Seat) -> crate::place::Result<State> {
            Ok(State::Idle)
        }
        // The other end of the same test: `despawn` is what takes the brief
        // away again.
        fn stop(&self, _: &Seat) -> crate::place::Result<()> {
            Ok(())
        }
        fn tell(&self, _: &Seat, _: &str) -> crate::place::Result<Delivery> {
            panic!("a kind that takes its order in argv is not told it as well")
        }
        // Asked for after the start, to report what is sitting in the seat.
        // Nothing of this test's is downstream of it.
        fn census(&self) -> crate::place::Result<crate::place::Census> {
            Ok(crate::place::Census::heard("", Vec::new()))
        }
        fn watch(&self, _: &mut dyn FnMut(crate::place::Event) -> bool) -> crate::place::Result<()> {
            panic!("spawn does not wait for anything")
        }
        fn here(&self) -> Option<Seat> {
            panic!("spawn opens a seat rather than asking which one it is in")
        }
    }

    /// [`Started`] for a kind that is told its order, which records what it heard.
    struct Told(std::cell::RefCell<Vec<Agent>>, std::cell::RefCell<Vec<Order>>, std::cell::RefCell<Vec<String>>);

    impl Place for Told {
        fn open(&self, order: &Order) -> crate::place::Result<Seat> {
            // A new id per seat, as a backend hands them out while the earlier
            // seats stand: one id twice is a seat that has gone (`wsp-960`).
            self.1.borrow_mut().push(order.clone());
            Ok(Seat::new(format!("w9:p{}", self.1.borrow().len())))
        }
        fn start(&self, _: &Seat, agent: &Agent) -> crate::place::Result<()> {
            self.0.borrow_mut().push(agent.clone());
            Ok(())
        }
        fn state(&self, _: &Seat) -> crate::place::Result<State> {
            // Busy once told anything, or once started with an order in argv
            // (`--` then the order): that start begins its turn on its own.
            let in_argv = self.0.borrow().last().is_some_and(|a| a.args.iter().any(|x| x == "--"));
            Ok(match self.2.borrow().is_empty() && !in_argv {
                true => State::Idle,
                false => State::Working,
            })
        }
        fn stop(&self, _: &Seat) -> crate::place::Result<()> {
            Ok(())
        }
        fn tell(&self, _: &Seat, text: &str) -> crate::place::Result<Delivery> {
            self.2.borrow_mut().push(text.to_string());
            Ok(Delivery::Started)
        }
        fn census(&self) -> crate::place::Result<crate::place::Census> {
            Ok(crate::place::Census::heard("", Vec::new()))
        }
        fn watch(&self, _: &mut dyn FnMut(crate::place::Event) -> bool) -> crate::place::Result<()> {
            panic!("spawn does not wait for anything")
        }
        fn here(&self) -> Option<Seat> {
            panic!("spawn opens a seat rather than asking which one it is in")
        }
    }

    /// Driven through the whole command: the brief that goes out in an
    /// unbriefed kind's argv is about the seat that was just opened, and the
    /// task it holds is the one that was just claimed into it.
    ///
    /// This is the failure `cmd_brief::At` exists to prevent and the reason
    /// `core-032` is not a one-line change. `cmd_brief::Briefing::live` reads
    /// where it is out of the process environment, and the process here is the
    /// *spawning* session — a governor, usually, holding a task of its own. Composed
    /// that way, every agent it started would be handed the governor's task,
    /// the governor's tree and the governor's pane, and would read all three as
    /// its own. So the assertion is on the pair: the claimed task is in the
    /// brief and the one this session is holding is not.
    /// `wsp-617`: a member's seat has `$WSP_EXIT` in its environment, at the
    /// path `$WSP_VERDICT` names, beside `$WSP_SEAT_KIND`.
    #[test]
    fn a_spawned_members_seat_has_its_exit_path_beside_its_verdict_and_kind() {
        crate::cycle::install_seats(&crate::cmd_spawn::Fleet);
        let _guard = no_backend();
        std::env::remove_var("WSP_BACKEND_PANE_ID");
        std::env::remove_var("WSP_BACKEND_WORKSPACE_ID");
        let store = seat("exit-env");
        let mut proj = Project::new("core");
        proj.roots = vec![rooted(&store, "core")];
        store.save_project(&proj).unwrap();
        let mut t = crate::model::Task::new("a row", "t-1");
        t.project = Some("core".into());
        t.body = "## Overview\nthe work\n".into();
        store.save_task(&t).unwrap();

        let place = Started(std::cell::RefCell::new(Vec::new()), std::cell::RefCell::new(Vec::new()));
        let flags = [("agent", "true"), ("kind", "opencode"), ("no-tree", "true")];
        assert_eq!(place_work(&place, &store, &Args::synth("spawn", &["t-1"], &flags)), 0);
        let opened = place.1.borrow().first().cloned().expect("no seat was opened");
        let path = crate::closing::verdict_path(&store, "t-1", crate::closing::Kind::Member).display().to_string();
        assert_eq!(opened.env.get("WSP_EXIT"), Some(&path), "{:?}", opened.env);
        assert_eq!(opened.env.get("WSP_VERDICT"), Some(&path));
        assert_eq!(opened.env.get(crate::throttle::SEAT_KIND).map(String::as_str), Some("member"));
    }

    #[test]
    fn a_spawn_composes_the_brief_for_the_seat_it_opened_and_not_for_itself() {
        crate::cycle::install_seats(&crate::cmd_spawn::Fleet);
        let _guard = no_backend();
        // The seat this process is in, unset — because `Briefing::live` reads
        // exactly these, and a test that inherited a real pane from the session
        // running it would pass on the wrong brief being right by accident. It
        // removes rather than exports, so nothing else in the process trips
        // over it; see `a_despawn_will_not_end_the_seat_it_is_running_in`.
        std::env::remove_var("WSP_BACKEND_PANE_ID");
        std::env::remove_var("WSP_BACKEND_WORKSPACE_ID");
        let store = seat("brief");
        let mut proj = Project::new("core");
        proj.roots = vec![rooted(&store, "core")];
        proj.body = "## Handbook\nread the source map first\n".into();
        store.save_project(&proj).unwrap();
        for (id, title, overview) in [
            ("t-1", "the one being handed over", "compose the brief into the order"),
            ("t-2", "what the spawner is holding", "not this agent's business"),
        ] {
            let mut t = crate::model::Task::new(title, id);
            t.project = Some("core".into());
            t.body = format!("## Overview\n{overview}\n");
            store.save_task(&t).unwrap();
        }

        let place = Started(std::cell::RefCell::new(Vec::new()), std::cell::RefCell::new(Vec::new()));
        let flags = [("agent", "true"), ("kind", "opencode"), ("no-tree", "true")];
        assert_eq!(place_work(&place, &store, &Args::synth("spawn", &["t-1"], &flags)), 0);

        // The seat's environment names the file, and the file is where the
        // brief went. Read out of the order the backend was asked to open,
        // because that is the value backend actually receives.
        let opened = place.1.borrow().first().cloned().expect("no seat was opened");
        let cfg: serde_json::Value =
            serde_json::from_str(opened.env.get("OPENCODE_CONFIG_CONTENT").expect("no config on the seat"))
                .expect("valid config");
        let named = cfg["instructions"][0].as_str().expect("no brief named").to_string();
        let brief = std::fs::read_to_string(&named).expect("named a file that is not there");

        // The brief, and the task it is about.
        assert!(brief.contains("compose the brief into the order"), "no overview: {brief}");
        // The handbook as where it lives, as a session holding a task is told
        // it (`core-059`), rather than its text.
        assert!(brief.contains("handbook of core · wsp project show <p> --handbook"), "no handbook: {brief}");
        assert!(!brief.contains("read the source map first"), "{brief}");
        assert!(brief.contains("t-1"), "{brief}");
        // And not the other one. A brief composed for this process rather than
        // for the seat would have named whatever the caller was holding.
        assert!(!brief.contains("not this agent's business"), "the spawner's task: {brief}");

        // Outside every working tree, which is `core-020` d2's correction: a
        // file wsp leaves in a checkout makes it permanently dirty.
        assert!(named.starts_with(store.state.to_str().unwrap()), "not beside the state: {named}");

        // The order itself, no longer asking for what the agent already has.
        let order = place.0.borrow().first().cloned().expect("nothing was started")
            .args
            .windows(2)
            .find(|w| w[0] == "--prompt")
            .map(|w| w[1].clone())
            .expect("no work order in the argv");
        assert!(order.contains("You have been claimed onto t-1"), "{order}");
        assert!(!order.contains("wsp brief --session"), "sent to fetch what it was given: {order}");
        // One argv element, and nothing in it backend will refuse: the encoder
        // rejects any control character, which is what put the brief in a file
        // rather than in this string.
        assert!(!order.contains('\n'), "a multi-line work order is refused by backend: {order:?}");

        // And the ending takes it away. A brief left behind is a stale answer
        // waiting to be handed to whoever is spawned onto the task next.
        assert_eq!(end_work(&place, &store, &Args::synth("despawn", &["t-1"], &[]), Caller::default(), &|_, _, _| {
            Leftovers { tree: Tree::Absent, legs: Vec::new(), builds: Vec::new(), far: None }
        }), 0);
        assert!(!std::path::Path::new(&named).exists(), "the brief outlived the seat: {named}");
    }

    /// `wsp-142`: a worklist spawn on a seat backend does not draw claimed with
    /// no room, no kind, and the tree the detached `worklist advance` stood in
    /// — the previous member's. The spawn knows all three, so the claim says
    /// them; this process standing somewhere else is the case that failed.
    #[test]
    fn a_spawns_claim_records_the_seat_the_tree_and_the_kind_it_opened_and_not_where_the_caller_stood() {
        crate::cycle::install_seats(&crate::cmd_spawn::Fleet);
        let _guard = no_backend();
        std::env::remove_var("WSP_BACKEND_PANE_ID");
        std::env::remove_var("WSP_BACKEND_WORKSPACE_ID");
        let store = seat("claim-where");
        let tree = std::path::Path::new(&rooted(&store, "core")).join("elsewhere");
        std::fs::create_dir_all(&tree).unwrap();
        let mut t = crate::model::Task::new("a member", "t-1");
        t.project = Some("core".into());
        store.save_task(&t).unwrap();

        let place = Started(std::cell::RefCell::new(Vec::new()), std::cell::RefCell::new(Vec::new()));
        let dir = tree.display().to_string();
        let flags = [("agent", "true"), ("kind", "opencode"), ("no-tree", "true"), ("cwd", dir.as_str())];
        assert_eq!(place_work(&place, &store, &Args::synth("spawn", &["t-1"], &flags)), 0);

        let claim = store.claims().get("t-1").cloned().expect("no claim");
        assert_eq!(claim["cwd"], json!(util::contract(&tree)), "the caller's directory, not the seat's");
        assert_eq!(claim["workspace_id"], json!("w9:p1"), "no room, so `worklist next` says it did not record");
        assert_eq!(claim["agent_kind"], json!("opencode"), "the kind waited on a census that never comes");
        assert_eq!(store.bindings()["w9:p1"]["agent_kind"], json!("opencode"));
    }

    /// `compounding-104`: a React row's verifier is spawned with its packet.
    /// What the spawn sends is one line, since an argv kind can carry nothing
    /// longer, so the packet cannot ride in it folded (its diff would lose
    /// which lines went out and which came in): the line names a file that
    /// holds it whole.
    #[test]
    fn a_react_rows_verifier_spawn_names_its_packet_file_and_the_file_keeps_the_diffs_lines() {
        let _guard = no_backend();
        std::env::remove_var("WSP_BACKEND_PANE_ID");
        std::env::remove_var("WSP_BACKEND_WORKSPACE_ID");
        let store = seat("verify-react");
        let sha = crate::verifier_packet::react_fixture(&store);
        let mut m = store.find_task("pj-001").unwrap();
        crate::verification::write(&mut m, &[crate::verification::Pass::opened(Some(sha.clone()), Some("opencode".into()))]);
        store.save_task(&m).unwrap();

        let place = Started(std::cell::RefCell::new(Vec::new()), std::cell::RefCell::new(Vec::new()));
        let flags = [("agent", "true"), ("verify", "true"), ("kind", "opencode"), ("no-tree", "true")];
        assert_eq!(place_work(&place, &store, &Args::synth("spawn", &["pj-001"], &flags)), 0);
        let order = place.0.borrow().first().cloned().expect("nothing was started")
            .args
            .windows(2)
            .find(|w| w[0] == "--prompt")
            .map(|w| w[1].clone())
            .expect("no work order in the argv");
        assert!(!order.contains('\n'), "{order:?}");
        let file = store.state_file("packets").join("pj-001.md");
        assert!(order.contains(&file.display().to_string()) && order.contains("read it first"), "{order}");
        assert!(order.contains("N25"), "the rule for a red rides in the order: {order}");
        let packet = std::fs::read_to_string(&file).expect("the packet was written");
        assert!(packet.contains("\n-  old();\n+  next();\n"), "{packet}");
        assert!(packet.contains("npm run check:box -- pane src/pane/Pane.tsx"), "{packet}");
    }

    /// `wsp-188`. A run's verifier is started on the member with `--verify`
    /// and holds nothing: no claim — the member's claim is its own agent's —
    /// and no slot, so governors.json is exactly what it was. Its seat goes on
    /// the member's open pass before the agent starts, which is how its brief
    /// and `wsp wip` know what it is; its order names the one verb it finishes
    /// with, on one line, because an argv kind can carry nothing longer.
    #[test]
    fn a_verifier_spawn_claims_nothing_writes_its_seat_on_the_pass_and_leaves_the_seats_alone() {
        let _guard = no_backend();
        std::env::remove_var("WSP_BACKEND_PANE_ID");
        std::env::remove_var("WSP_BACKEND_WORKSPACE_ID");
        let store = seat("verify");
        rooted(&store, "core");
        let mut m = crate::model::Task::new("a member", "t-1");
        m.project = Some("core".into());
        m.status_raw = crate::model::Status::Review.as_str().into();
        crate::verification::write(&mut m, &[crate::verification::Pass::opened(Some("abc1234".into()), Some("opencode".into()))]);
        store.save_task(&m).unwrap();
        store.set_governor("core", json!({ "workspace": "w1", "pane": "w1:p1" }));
        let governors = std::fs::read_to_string(store.state.join("governors.json")).unwrap();

        let place = Started(std::cell::RefCell::new(Vec::new()), std::cell::RefCell::new(Vec::new()));
        let flags = [("agent", "true"), ("verify", "true"), ("kind", "opencode"), ("no-tree", "true")];
        assert_eq!(place_work(&place, &store, &Args::synth("spawn", &["t-1"], &flags)), 0);

        assert!(store.claims().is_empty(), "a verifier claims nothing");
        assert!(store.bindings().is_empty(), "and binds nothing: the pass is the record");
        let ps = crate::verification::passes(&store.find_task("t-1").unwrap());
        assert_eq!(ps[0].pane.as_deref(), Some("w9:p1"), "its seat is on the pass");
        assert_eq!(store.find_task("t-1").unwrap().status(), crate::model::Status::Review, "the member is not moved");
        assert_eq!(
            std::fs::read_to_string(store.state.join("governors.json")).unwrap(),
            governors,
            "governors.json untouched by a verifier spawn"
        );
        let opened = place.1.borrow().first().cloned().expect("no seat was opened");
        assert_eq!(opened.label, "t-1 · verifying", "named against its member");
        let order = place.0.borrow().first().cloned().expect("nothing was started")
            .args
            .windows(2)
            .find(|w| w[0] == "--prompt")
            .map(|w| w[1].clone())
            .expect("no work order in the argv");
        assert!(order.contains("wsp verified t-1 --holds --from FILE") && order.contains("read-only"), "{order}");
        assert!(order.contains("at abc1234"), "and the commit it is to read: {order}");
        assert!(!order.contains('\n'), "{order:?}");

        // And it refuses the one combination that would touch a seat.
        let govern = [("agent", "true"), ("verify", "true"), ("govern", "true")];
        assert_eq!(place_work(&place, &store, &Args::synth("spawn", &["t-1"], &govern)), 2);
        // With no pass open there is nothing to verify, and no agent is started.
        let mut m = store.find_task("t-1").unwrap();
        crate::verification::write(&mut m, &[]);
        store.save_task(&m).unwrap();
        let started = place.0.borrow().len();
        assert_eq!(place_work(&place, &store, &Args::synth("spawn", &["t-1"], &flags)), 1);
        assert_eq!(place.0.borrow().len(), started, "no pass, no agent");
    }

    /// `wsp-292`. A leg is spawned with `--leg` and holds nothing: no claim, no
    /// slot. Its seat goes on its entry before the agent starts, the pane is bound
    /// to the row, the start line is on the log, and it runs at the entry's tier,
    /// which is Sonnet when the entry names none. Its order is one line.
    #[test]
    fn a_leg_spawn_claims_nothing_seats_the_entry_binds_the_row_and_runs_on_sonnet() {
        crate::cycle::install_seats(&crate::cmd_spawn::Fleet);
        let _guard = no_backend();
        std::env::remove_var("WSP_BACKEND_PANE_ID");
        std::env::remove_var("WSP_BACKEND_WORKSPACE_ID");
        let store = seat("leg");
        rooted(&store, "core");
        let mut m = crate::model::Task::new("a staged row", "t-1");
        m.project = Some("core".into());
        m.status_raw = crate::model::Status::Doing.as_str().into();
        // The member's own `agent` line is Opus; a leg must not read it.
        m.body = "## Overview\nthe work\n\n## Log\n- 2026-10-18 started\n".to_string();
        let plan = crate::legs::Leg {
            policy: crate::model::Policy::parse("claude opus high").unwrap(),
            why: Some("decides which layer owns it".into()),
            ..crate::legs::Leg::pending("plan", "decide")
        };
        crate::legs::write(&mut m, &[crate::legs::Leg::pending("scout", "find the layers"), plan]);
        store.save_task(&m).unwrap();

        let place = Told(std::cell::RefCell::new(Vec::new()), std::cell::RefCell::new(Vec::new()), std::cell::RefCell::new(Vec::new()));
        // `--kind opencode` is the spawn's own and a leg ignores it: the entry's policy decides.
        let flags = |leg: &'static str| [("agent", "true"), ("leg", leg), ("kind", "opencode"), ("no-tree", "true")];
        // Not ready: refused, and nothing was opened.
        assert_eq!(place_work(&place, &store, &Args::synth("spawn", &["t-1"], &flags("plan"))), 1);
        assert!(place.1.borrow().is_empty(), "no seat for a leg that waits");
        assert_eq!(place_work(&place, &store, &Args::synth("spawn", &["t-1"], &flags("nope"))), 2);

        assert_eq!(place_work(&place, &store, &Args::synth("spawn", &["t-1"], &flags("scout"))), 0);
        assert!(store.claims().is_empty(), "a leg claims nothing");
        assert_eq!(store.bindings()["w9:p1"]["task_id"], "t-1", "but the pane is bound to the row");
        let ls = crate::legs::legs(&store.find_task("t-1").unwrap());
        assert_eq!(ls[0].pane.as_deref(), Some("w9:p1"), "its seat is on its entry");
        assert_eq!(ls[0].state, crate::legs::State::Running);
        let log = store.find_task("t-1").unwrap().section("Log").unwrap();
        assert!(log.contains("leg scout started by pane w9:p1 · spawned at sonnet/medium"), "{log}");
        assert!(!log.contains("claimed by pane"), "{log}");
        assert_eq!(place.1.borrow()[0].label, "t-1 · scout");
        // Its exit is its baton's file, and `wsp submit` is told it is a leg's (`wsp-617`).
        let baton = crate::closing::baton_path(&store, "t-1", "scout").display().to_string();
        assert_eq!(place.1.borrow()[0].env.get("WSP_EXIT"), Some(&baton));
        assert_eq!(place.1.borrow()[0].env.get("WSP_BATON"), Some(&baton));
        assert_eq!(place.1.borrow()[0].env.get(crate::throttle::SEAT_KIND).map(String::as_str), Some("leg"));
        let argv = place.0.borrow()[0].args.clone();
        assert_eq!(place.0.borrow()[0].kind, "claude", "the entry's kind, not the flag's");
        assert!(argv.iter().any(|a| a == "sonnet") && !argv.iter().any(|a| a.contains("opus")), "{argv:?}");
        // Claude takes it in argv (`wsp-476`): last, after `--`, and never told.
        assert!(place.2.borrow().is_empty(), "no tell for an order that went out in argv");
        let order = argv.last().cloned().expect("the order is the last argument");
        assert_eq!(argv[argv.len() - 2], "--");
        assert!(order.contains("leg scout of t-1") && order.contains("End with `wsp submit t-1`"), "{order}");
        assert!(!order.contains("wsp review") && !order.contains("last leg"), "a leg that is not last is not told of review: {order}");
        assert!(!order.contains('\n'), "{order:?}");

        // Scout done, `plan` is the last leg of the record, and its order names
        // `review` as the one command that ends it (`wsp-354`).
        place.0.borrow_mut().clear();
        let mut t = store.find_task("t-1").unwrap();
        let mut ls = crate::legs::legs(&t);
        ls[0].state = crate::legs::State::Done;
        crate::legs::write(&mut t, &ls);
        store.save_task(&t).unwrap();
        assert_eq!(place_work(&place, &store, &Args::synth("spawn", &["t-1"], &flags("plan"))), 0);
        let order = place.0.borrow().last().and_then(|a| a.args.last().cloned()).expect("the last leg's order is in argv");
        assert!(place.2.borrow().is_empty(), "and not told");
        assert!(order.contains("leg plan of t-1") && order.contains("last leg: end with `wsp submit t-1`"), "{order}");
        assert!(order.contains("then `wsp submit t-1` alone") && order.contains("ends the row"), "{order}");
        assert!(!order.contains('\n'), "{order:?}");
    }

    /// `wsp-504`. A piece is spawned with `--piece` and holds nothing, as a leg does:
    /// no claim, its seat on its entry, the pane bound to the row with `"piece": n`, the
    /// start line on the log, the entry's tier. A piece of a later batch is refused while
    /// the batch before is open, and `block` from a piece's pane leaves the row `doing`.
    #[test]
    fn a_piece_spawn_claims_nothing_seats_the_entry_binds_the_row_and_refuses_a_later_batch() {
        crate::cycle::install_seats(&crate::cmd_spawn::Fleet);
        let _guard = no_backend();
        std::env::remove_var("WSP_BACKEND_PANE_ID");
        std::env::remove_var("WSP_BACKEND_WORKSPACE_ID");
        let store = seat("piece");
        rooted(&store, "core");
        let mut m = crate::model::Task::new("a row of pieces", "t-1");
        m.project = Some("core".into());
        m.status_raw = crate::model::Status::Doing.as_str().into();
        m.body = "## Overview\nthe work\n\n## Log\n- 2026-10-18 started\n".to_string();
        let mut rec = crate::pieces::Record::default();
        rec.pieces = vec![
            crate::pieces::Piece::pending(1, "types", 1),
            crate::pieces::Piece::pending(2, "board", 1),
            crate::pieces::Piece {
                policy: crate::model::Policy::parse("claude opus high").unwrap(),
                why: Some("decides the layout".into()),
                ..crate::pieces::Piece::pending(3, "rail", 2)
            },
        ];
        crate::pieces::write(&mut m, &rec);
        store.save_task(&m).unwrap();

        let place = Told(std::cell::RefCell::new(Vec::new()), std::cell::RefCell::new(Vec::new()), std::cell::RefCell::new(Vec::new()));
        let flags = |n: &'static str| [("agent", "true"), ("piece", n), ("kind", "opencode"), ("no-tree", "true")];
        // Batch 2 while batch 1 is open: refused, nothing opened, nothing seated.
        assert_eq!(place_work(&place, &store, &Args::synth("spawn", &["t-1"], &flags("3"))), 1);
        assert!(place.1.borrow().is_empty(), "no seat for a piece of a later batch");
        assert_eq!(place_work(&place, &store, &Args::synth("spawn", &["t-1"], &flags("9"))), 2);
        assert_eq!(place_work(&place, &store, &Args::synth("spawn", &["t-1"], &[("agent", "true"), ("piece", "1"), ("leg", "x")])), 2);

        assert_eq!(place_work(&place, &store, &Args::synth("spawn", &["t-1"], &flags("1"))), 0);
        assert!(store.claims().is_empty(), "a piece claims nothing");
        let b = store.bindings()["w9:p1"].clone();
        assert_eq!((b["task_id"].as_str(), b["piece"].as_u64()), (Some("t-1"), Some(1)), "the pane is bound to the row, as piece 1");
        let r = crate::pieces::record(&store.find_task("t-1").unwrap());
        assert_eq!(r.pieces[0].pane.as_deref(), Some("w9:p1"), "its seat is on its entry");
        assert_eq!(r.pieces[0].state, crate::pieces::State::Running);
        assert_eq!(r.pieces[1].state, crate::pieces::State::Pending);
        let log = store.find_task("t-1").unwrap().section("Log").unwrap();
        assert!(log.contains("piece 1 started by pane w9:p1 · spawned at sonnet/medium"), "{log}");
        assert!(!log.contains("claimed by pane"), "{log}");
        assert_eq!(place.1.borrow()[0].label, "t-1 · piece 1");
        let argv = place.0.borrow()[0].args.clone();
        assert_eq!(place.0.borrow()[0].kind, "claude", "the entry's kind, not the flag's");
        let order = argv.last().cloned().expect("the order is the last argument");
        assert!(order.contains("piece 1 of t-1") && order.contains("wsp piece done --note FILE"), "{order}");
        assert!(order.contains("blocks your piece and not the row") && !order.contains('\n'), "{order:?}");
        // Spawned again before its seat is anyone's? It is running with a seat: refused.
        assert_eq!(place_work(&place, &store, &Args::synth("spawn", &["t-1"], &flags("1"))), 1);

        // The second of the batch, beside it; the row is still `doing`.
        assert_eq!(place_work(&place, &store, &Args::synth("spawn", &["t-1"], &flags("2"))), 0);
        let r = crate::pieces::record(&store.find_task("t-1").unwrap());
        assert!(r.pieces[..2].iter().all(|p| p.state == crate::pieces::State::Running));
        let log = store.find_task("t-1").unwrap().section("Log").unwrap();
        assert!(log.contains("piece 2 started by pane w9:p2"), "{log}");
        assert_eq!(store.find_task("t-1").unwrap().status(), crate::model::Status::Doing);
    }

    /// `wsp-230`. A barrier check is started on the list with `--check N`, and
    /// holds nothing: no claim, no binding, no slot. Its seat goes on the
    /// group's open check before the agent starts, it is named against its
    /// list, and its order is the barrier's — on one line, ending in the verbs
    /// that record it rather than in a `wsp review` of a row it does not have.
    #[test]
    fn a_check_spawn_claims_nothing_writes_its_seat_on_the_group_and_leaves_the_seats_alone() {
        let _guard = no_backend();
        std::env::remove_var("WSP_BACKEND_PANE_ID");
        std::env::remove_var("WSP_BACKEND_WORKSPACE_ID");
        let store = seat("check");
        let mut core = Project::new("core");
        core.roots = vec![store.root.display().to_string()];
        store.save_project(&core).unwrap();
        let mut m = crate::model::Task::new("a member", "t-1");
        m.project = Some("core".into());
        m.status_raw = crate::model::Status::Review.as_str().into();
        store.save_task(&m).unwrap();
        let mut w = crate::model::Worklist::new("run", "r");
        w.set_groups(&[crate::model::Group { members: vec!["t-1".into()], stop: "it builds".into(), ..Default::default() }]);
        w.set_status(crate::model::WorklistStatus::Running);
        store.save_worklist(&w).unwrap();
        store.set_governor("core", json!({ "workspace": "w1", "pane": "w1:p1" }));
        let governors = std::fs::read_to_string(store.state.join("governors.json")).unwrap();

        let place = Started(std::cell::RefCell::new(Vec::new()), std::cell::RefCell::new(Vec::new()));
        let flags = [("agent", "true"), ("check", "1"), ("kind", "opencode"), ("no-tree", "true")];
        assert_eq!(place_work(&place, &store, &Args::synth("spawn", &["run"], &flags)), 1, "no check is open, so no agent");
        assert!(place.0.borrow().is_empty());

        assert!(crate::barrier::open(&store, &w, 1, None, None, &|_| false).is_some());
        assert_eq!(place_work(&place, &store, &Args::synth("spawn", &["run"], &flags)), 0);
        assert!(store.claims().is_empty() && store.bindings().is_empty(), "a check claims and binds nothing");
        assert_eq!(crate::barrier::seat_of(&store, "w9:p1"), Some(("run".into(), 1)), "its seat is on the group's check");
        assert_eq!(std::fs::read_to_string(store.state.join("governors.json")).unwrap(), governors, "governors.json untouched");
        let opened = place.1.borrow().last().cloned().expect("no seat was opened");
        assert_eq!(opened.label, "run · barrier 1", "named against its list");
        let order = place.0.borrow().last().cloned().expect("nothing was started")
            .args
            .windows(2)
            .find(|w| w[0] == "--prompt")
            .map(|w| w[1].clone())
            .expect("no work order in the argv");
        assert!(order.contains("wsp worklist go run --from FILE") && order.contains("it builds"), "{order}");
        assert!(order.contains("wsp ask run -") && !order.contains("wsp review"), "{order}");
        assert!(!order.contains('\n'), "{order:?}");

        for bad in [&[("agent", "true"), ("check", "1"), ("govern", "true")][..], &[("agent", "true"), ("check", "x")][..]] {
            assert_eq!(place_work(&place, &store, &Args::synth("spawn", &["run"], bad)), 2, "{bad:?}");
        }
    }

    /// `wsp-089`. A check spawned on a barrier that has already passed with no
    /// agent finds no check to go on: the seat it opened is ended there and
    /// then, its stretch goes on the log for effort.json, and the check's tree
    /// is taken in the same step — not left for the sweep to keep for a seat
    /// standing in it, which it did for thirteen hours.
    #[test]
    fn a_check_spawn_with_no_check_to_go_on_ends_its_seat_and_takes_its_tree() {
        let _guard = no_backend();
        std::env::remove_var("WSP_BACKEND_PANE_ID");
        std::env::remove_var("WSP_BACKEND_WORKSPACE_ID");
        let store = seat("check-orphan");
        let repo = store.root.join("repo");
        wsp_testkit::repo_at(&repo, &[(".gitignore", "target/\n.worktrees/\n")], "first");
        let tree = repo.join(".worktrees").join(crate::barrier::subject("run", 1));
        wsp_testkit::git(&repo, &["worktree", "add", "--quiet", "--detach", &tree.display().to_string()]);
        let mut core = Project::new("core");
        core.roots = vec![repo.display().to_string()];
        store.save_project(&core).unwrap();
        let mut m = crate::model::Task::new("a member", "t-1");
        m.project = Some("core".into());
        m.status_raw = crate::model::Status::Review.as_str().into();
        store.save_task(&m).unwrap();
        let mut w = crate::model::Worklist::new("run", "r");
        w.set_groups(&[crate::model::Group { members: vec!["t-1".into()], stop: "it builds".into(), ..Default::default() }]);
        w.set_status(crate::model::WorklistStatus::Running);
        store.save_worklist(&w).unwrap();
        // The barrier opens and passes with no agent ever seated on it.
        assert!(crate::barrier::open(&store, &w, 1, None, None, &|_| false).is_some());
        assert_eq!(crate::barrier::settle(&store, "run", 1, crate::barrier::State::Passes), None, "no seat was on it");

        let place = Twinned(std::cell::RefCell::new(Vec::new()));
        let flags = [("agent", "true"), ("check", "1"), ("kind", "opencode"), ("no-tree", "true")];
        assert_eq!(place_work(&place, &store, &Args::synth("spawn", &["run"], &flags)), 1, "no check is open, so no agent");
        assert_eq!(*place.0.borrow(), vec!["w9:p2".to_string()], "the seat it opened is ended");
        assert_eq!(crate::barrier::seat_of(&store, "w9:p2"), None, "and no check names it");
        assert!(!tree.exists(), "the check's tree is taken in the same step");
        let log = std::fs::read_to_string(store.state_file("cycle.log")).unwrap_or_default();
        assert!(log.contains("removed barrier check tree") && !log.contains("kept barrier check tree"), "{log}");
        // The event log's `barrier-check-orphaned` lines, as timeline's `list_events` reads them: `(ts, kind, data)`.
        let ev: Vec<(String, String, Value)> = std::fs::read_to_string(store.state_file("events.jsonl"))
            .unwrap_or_default()
            .lines()
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .filter(|v| v["kind"] == "barrier-check-orphaned")
            .map(|v| (v["ts"].as_str().unwrap_or_default().to_string(), "barrier-check-orphaned".to_string(), v["data"].clone()))
            .collect();
        assert_eq!(ev.len(), 1, "{ev:?}");
        assert_eq!((ev[0].2["id"].as_str(), ev[0].2["group"].as_u64(), ev[0].2["seat"].as_str()), (Some("run"), Some(1), Some("w9:p2")));
        let _ = std::fs::remove_dir_all(&store.root);
    }

    /// The whole of robustness-010, at the one line where it happens.
    ///
    /// Every softer answer to two agents in one checkout has been tried in this
    /// repository and each failed the same way — an agent that has to remember
    /// a rule is halfway past it when it matters. So the tree is not something
    /// an agent asks for, it is where `spawn` opens the pane; and the assertion
    /// that matters is that a task seat is *not* opened at the project root.
    ///
    /// A project seat still is. It has nothing to branch for and nothing to
    /// land, and it is where somebody reading the whole tree wants to stand.
    #[test]
    fn a_task_seat_is_opened_in_a_checkout_of_its_own_and_a_project_seat_is_not() {
        let _guard = no_backend();
        let store = seat("tree");
        let root = store.root.join("repo");
        std::fs::create_dir_all(&root).unwrap();
        for argv in [
            vec!["init", "--quiet", "-b", "master"],
            vec!["commit", "--quiet", "--allow-empty", "-m", "first"],
        ] {
            let out = wsp_base::calls::Command::new("git")
                .arg("-C")
                .arg(&root)
                .args(&argv)
                .env_remove("GIT_INDEX_FILE")
                .env("GIT_AUTHOR_NAME", "t")
                .env("GIT_AUTHOR_EMAIL", "t@t")
                .env("GIT_COMMITTER_NAME", "t")
                .env("GIT_COMMITTER_EMAIL", "t@t")
                .output()
                .unwrap();
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        }
        let mut proj = Project::new("robustness");
        proj.roots = vec![root.display().to_string()];
        store.save_project(&proj).unwrap();
        let mut task = crate::model::Task::new("one tree each", "t-1");
        task.project = Some("robustness".into());
        store.save_task(&task).unwrap();

        let opened = |args: Args| {
            let place = Opens(std::cell::RefCell::new(Vec::new()));
            place_work(&place, &store, &args);
            let cwd = place.0.borrow().first().and_then(|o| o.cwd.clone()).unwrap_or_default();
            cwd
        };

        let cwd = opened(Args::synth("spawn", &["t-1"], &[]));
        assert!(
            cwd.ends_with(".worktrees/t-1"),
            "a task seat was opened in the shared trunk: {cwd}"
        );
        assert!(std::path::Path::new(&cwd).join(".git").exists(), "{cwd} is not a checkout");

        let cwd = opened(Args::synth("spawn", &[], &[("project", "robustness")]));
        assert_eq!(
            util::real(&cwd),
            util::real(&root.display().to_string()),
            "a project seat left the trunk"
        );

        // `--govern` seats an agent on a project, and a task is not one. The
        // near miss is the expensive one: a claim on a piece of work plus a
        // sentence telling the agent it is answerable for everything above it,
        // which is the confusion the slot exists to end. Refused before
        // anything is opened, so a typo costs nothing.
        let place = Opens(std::cell::RefCell::new(Vec::new()));
        let code = place_work(
            &place,
            &store,
            &Args::synth("spawn", &["t-1"], &[("govern", "true")]),
        );
        assert_eq!(code, 2, "--govern on a task was accepted");
        assert!(place.0.borrow().is_empty(), "it opened a workspace before refusing");

        let _ = std::fs::remove_dir_all(&store.root);
    }

    /// A backend with one standing seat, `w1:p1`, that opens `w9:p2` and
    /// remembers which seats it was told to stop.
    struct Twinned(std::cell::RefCell<Vec<String>>);

    impl Place for Twinned {
        fn open(&self, _: &Order) -> crate::place::Result<Seat> {
            Ok(Seat::new("w9:p2"))
        }
        fn stop(&self, seat: &Seat) -> crate::place::Result<()> {
            self.0.borrow_mut().push(seat.as_str().to_string());
            Ok(())
        }
        fn start(&self, _: &Seat, _: &Agent) -> crate::place::Result<()> {
            panic!("the second seat is not started")
        }
        fn tell(&self, _: &Seat, _: &str) -> crate::place::Result<Delivery> {
            panic!("the second seat is not told")
        }
        fn state(&self, seat: &Seat) -> crate::place::Result<State> {
            Ok(if seat.as_str() == "w1:p1" { State::Working } else { State::Empty })
        }
        fn census(&self) -> crate::place::Result<crate::place::Census> {
            panic!("spawn is about one seat")
        }
        fn watch(&self, _: &mut dyn FnMut(crate::place::Event) -> bool) -> crate::place::Result<()> {
            panic!("spawn does not wait for anything")
        }
        fn here(&self) -> Option<Seat> {
            None
        }
    }

    /// `wsp-040`: the key's attempt is the seats the row's log has already had,
    /// read before this spawn's own claim. A row with one ended seat and a
    /// reopen is attempt 1, not 0 again (the manager refused 0 as a key that
    /// had already run). Leg and piece starts count; a note quoting a claim,
    /// and wsp's own `started by` line, do not.
    #[test]
    fn a_reopened_row_with_one_ended_seat_is_keyed_at_attempt_1() {
        let store = seat("key-reopen");
        let mut t = crate::model::Task::new("reopened", "t-1");
        t.status_raw = "doing".into();
        store.save_task(&t).unwrap();
        assert_eq!(spawn_key(&store, Some("t-1")).map(|k| k.attempt), Some(0), "a row's first seat");

        t.log("started by wsp: m1-fixes group 1");
        t.log("claimed by pane cpd-243 · spawned at opus/high · packet 8279");
        t.log("wsp: started by this run m1-fixes group 1");
        t.log("released after 4m · ran opus-5-5/high · 30 turns");
        t.log("review: summary: done");
        t.log("sent back: the row's case is different; it was claimed by pane cpd-243 and ended");
        store.save_task(&t).unwrap();
        let key = spawn_key(&store, Some("t-1")).expect("a row's key");
        assert_eq!(key.row.0, "t-1");
        assert_eq!(key.attempt, 1, "one ended seat and a reopen");

        t.log("leg scout started by pane cpd-244 · spawned at sonnet/medium");
        t.log("leg scout ended after 2m");
        t.log("piece 1 started by pane cpd-245");
        store.save_task(&t).unwrap();
        assert_eq!(spawn_key(&store, Some("t-1")).map(|k| k.attempt), Some(3), "legs and pieces are seats too");
        assert_eq!(spawn_key(&store, None), None, "no row, no key");
        let _ = std::fs::remove_dir_all(&store.root);
    }

    /// `wsp-941`: a key is for a row named by its id. A run's name that one
    /// open row's title mentions is not that row. Under `find_task`, retro-11b's
    /// governors were keyed `wsp-928/0` and `wsp-928/1`, and the manager's fold
    /// bound both panes to wsp-928.
    #[test]
    fn a_name_in_a_rows_title_is_no_key_for_that_row() {
        let store = seat("key-title");
        let mut t = crate::model::Task::new("A member's packet says submit (retro-11b: three rows hit it)", "t-928");
        t.status_raw = "todo".into();
        store.save_task(&t).unwrap();
        assert!(store.find_task("retro-11b").is_some(), "the premise: a title search finds the row");

        assert_eq!(spawn_key(&store, Some("retro-11b")), None, "keyed a seat by a row its title search found");
        assert_eq!(spawn_key(&store, Some("t-928")).map(|k| k.row.0), Some("t-928".into()), "the row's own id still keys");
        let _ = std::fs::remove_dir_all(&store.root);
    }

    /// `wsp-941`: under `--govern` the needle is a scope, and a project named in
    /// one open row's title is still the project. A rotation and a reseat hand
    /// `resolve` the project id off the record. Through `find_task` that id
    /// resolved to a row of another project, so the successor stood in that
    /// project, and a bare `spawn <project> --govern` was refused as a task.
    #[test]
    fn a_governed_project_is_not_a_row_whose_title_names_it() {
        let store = seat("govern-title");
        store.save_project(&Project::new("robustness")).unwrap();
        store.save_project(&Project::new("other")).unwrap();
        let mut t = crate::model::Task::new("Port the robustness checks to the hub", "o-1");
        t.status_raw = "todo".into();
        t.project = Some("other".into());
        store.save_task(&t).unwrap();
        assert!(store.find_task("robustness").is_some(), "the premise: a title search finds the row");
        let index = Index::new(store.projects());

        let w = resolve(&store, &Args::synth("spawn", &["robustness"], &[("govern", "true")]), &index)
            .expect("a project is a scope");
        assert_eq!(w.task, None, "a governor resolved to a row its scope's name is in the title of");
        assert_eq!(w.project.as_deref(), Some("robustness"));

        // An exact id is still a row, so `place_work` refuses it as one.
        let w = resolve(&store, &Args::synth("spawn", &["o-1"], &[("govern", "true")]), &index).unwrap();
        assert_eq!(w.task.as_deref(), Some("o-1"));
        // And without `--govern` the title search is the convenience it always was.
        let w = resolve(&store, &Args::synth("spawn", &["robustness"], &[]), &index).unwrap();
        assert_eq!(w.task.as_deref(), Some("o-1"));
        let _ = std::fs::remove_dir_all(&store.root);
    }

    /// A backend whose `open` is where another start of the same leg seats it
    /// first (`wsp-1191`): it writes `w1:p1` onto the entry, then opens `w9:p2`.
    struct Raced<'a>(&'a Store, std::cell::RefCell<Vec<String>>);

    impl Place for Raced<'_> {
        fn open(&self, _: &Order) -> crate::place::Result<Seat> {
            let stand = leg_seat::Standing { room: None, cwd: None, kind: "claude" };
            assert!(leg_seat::attach(self.0, "t-1", "scout", "w1:p1", &stand), "the other start seats it first");
            Ok(Seat::new("w9:p2"))
        }
        fn stop(&self, seat: &Seat) -> crate::place::Result<()> {
            self.1.borrow_mut().push(seat.as_str().to_string());
            Ok(())
        }
        fn start(&self, _: &Seat, _: &Agent) -> crate::place::Result<()> {
            panic!("the second seat is not started")
        }
        fn tell(&self, _: &Seat, _: &str) -> crate::place::Result<Delivery> {
            panic!("the second seat is not told")
        }
        fn state(&self, _: &Seat) -> crate::place::Result<State> {
            Ok(State::Empty)
        }
        fn census(&self) -> crate::place::Result<crate::place::Census> {
            panic!("spawn is about one seat")
        }
        fn watch(&self, _: &mut dyn FnMut(crate::place::Event) -> bool) -> crate::place::Result<()> {
            panic!("spawn does not wait for anything")
        }
        fn here(&self) -> Option<Seat> {
            None
        }
    }

    /// `wsp-1191`/`wsp-1222`: a leg's start whose seat lost the race to another
    /// start of the same leg ends its own terminal, starts nothing in it, and
    /// leaves the first seat on the entry.
    #[test]
    fn a_leg_start_that_lost_the_race_closes_its_own_terminal_and_leaves_the_first_seat() {
        crate::cycle::install_seats(&crate::cmd_spawn::Fleet);
        let _guard = no_backend();
        std::env::remove_var("WSP_BACKEND_PANE_ID");
        std::env::remove_var("WSP_BACKEND_WORKSPACE_ID");
        let store = seat("leg-twin");
        rooted(&store, "core");
        let mut m = crate::model::Task::new("a staged row", "t-1");
        m.project = Some("core".into());
        m.status_raw = crate::model::Status::Doing.as_str().into();
        m.body = "## Overview\nthe work\n\n## Log\n- 2026-10-18 started\n".to_string();
        crate::legs::write(&mut m, &[crate::legs::Leg::pending("scout", "find the layers")]);
        store.save_task(&m).unwrap();

        let place = Raced(&store, Default::default());
        let flags = [("agent", "true"), ("leg", "scout"), ("kind", "opencode"), ("no-tree", "true")];
        assert_eq!(place_work(&place, &store, &Args::synth("spawn", &["t-1"], &flags)), 1, "the second start is refused");
        assert_eq!(*place.1.borrow(), vec!["w9:p2".to_string()], "its own terminal, and only it, was ended");
        let ls = crate::legs::legs(&store.find_task("t-1").unwrap());
        assert_eq!(ls[0].pane.as_deref(), Some("w1:p1"), "the first seat stays on the entry");
        assert_eq!(ls[0].state, crate::legs::State::Running, "and the leg is not unopened");
        let _ = std::fs::remove_dir_all(&store.root);
    }

    /// A backend that remembers which seats it was told to stop, and has
    /// nothing else to say.
    struct Stops(std::cell::RefCell<Vec<String>>);

    impl Place for Stops {
        fn open(&self, _: &Order) -> crate::place::Result<Seat> {
            panic!("the seat is open")
        }
        fn stop(&self, seat: &Seat) -> crate::place::Result<()> {
            self.0.borrow_mut().push(seat.as_str().to_string());
            Ok(())
        }
        fn start(&self, _: &Seat, _: &Agent) -> crate::place::Result<()> {
            panic!("a refused seat is not started")
        }
        fn tell(&self, _: &Seat, _: &str) -> crate::place::Result<Delivery> {
            panic!("a refused seat is not told")
        }
        fn state(&self, _: &Seat) -> crate::place::Result<State> {
            Ok(State::Empty)
        }
        fn census(&self) -> crate::place::Result<crate::place::Census> {
            panic!("about one seat")
        }
        fn watch(&self, _: &mut dyn FnMut(crate::place::Event) -> bool) -> crate::place::Result<()> {
            panic!("nothing waited for")
        }
        fn here(&self) -> Option<Seat> {
            None
        }
    }

    /// `wsp-040`: a spawn the manager refuses leaves no seat standing. The
    /// terminal `open` put up is stopped, and the member's claim on it is let
    /// go, so the row can be seated again; a seat with no claim (a verifier,
    /// a leg) is stopped and nothing of the row's is touched.
    #[test]
    fn a_seat_the_manager_refused_is_closed_and_its_claim_let_go() {
        let store = seat("denied");
        let mut task = crate::model::Task::new("refused", "t-1");
        task.status_raw = "doing".into();
        store.save_task(&task).unwrap();
        store.set_agent("a-1", json!({ "seat": "cpd-248", "started": "2026-11-17T18:54:00Z" }));
        store.set_binding("cpd-248", json!({ "task_id": "t-1", "pane_id": "cpd-248" }));
        store.set_claim("t-1", json!({ "agent_id": "a-1", "claimed_at": "2026-11-17T18:54:01Z" }));

        let place = Stops(Default::default());
        denied(&place, &store, &Seat::new("cpd-248"), true);
        assert_eq!(*place.0.borrow(), vec!["cpd-248".to_string()], "the terminal it opened was closed");
        assert!(store.panes_for_task("t-1").is_empty(), "no seat is bound to the row");
        assert!(!store.claims().contains_key("t-1"), "the claim was let go");

        // Not a member: the seat goes, a claim that is somebody else's stays.
        store.set_agent("a-2", json!({ "seat": "cpd-250", "started": "2026-11-17T19:00:00Z" }));
        store.set_binding("cpd-250", json!({ "task_id": "t-1", "pane_id": "cpd-250" }));
        store.set_claim("t-1", json!({ "agent_id": "a-2", "claimed_at": "2026-11-17T19:00:01Z" }));
        let place = Stops(Default::default());
        denied(&place, &store, &Seat::new("cpd-251"), false);
        assert_eq!(*place.0.borrow(), vec!["cpd-251".to_string()]);
        assert!(store.claims().contains_key("t-1"), "the member's claim is untouched");
        let _ = std::fs::remove_dir_all(&store.root);
    }

    /// `wsp-603`, the first done-when: a spawn whose readiness retry brings up a
    /// second pane for a row that has a bound, claimed, standing seat ends the
    /// second at once, logs it, and leaves the one seat bound and the claim with
    /// its holder. A holder that is gone does not count, and `--force` is a
    /// person taking the row.
    #[test]
    fn a_second_seat_for_a_row_with_a_standing_claim_is_ended_and_logged() {
        let _guard = no_backend();
        let store = seat("twin");
        let root = store.root.join("repo");
        std::fs::create_dir_all(&root).unwrap();
        for argv in [
            vec!["init", "--quiet", "-b", "master"],
            vec!["commit", "--quiet", "--allow-empty", "-m", "first"],
        ] {
            let out = wsp_base::calls::Command::new("git")
                .arg("-C")
                .arg(&root)
                .args(&argv)
                .env_remove("GIT_INDEX_FILE")
                .env("GIT_AUTHOR_NAME", "t")
                .env("GIT_AUTHOR_EMAIL", "t@t")
                .env("GIT_COMMITTER_NAME", "t")
                .env("GIT_COMMITTER_EMAIL", "t@t")
                .output()
                .unwrap();
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        }
        let mut proj = Project::new("robustness");
        proj.roots = vec![root.display().to_string()];
        store.save_project(&proj).unwrap();
        let mut task = crate::model::Task::new("started once", "t-1");
        task.project = Some("robustness".into());
        task.status_raw = "doing".into();
        store.save_task(&task).unwrap();
        store.set_agent("a-1", json!({ "seat": "w1:p1", "started": "2026-10-01T00:00:00Z" }));
        store.set_binding("w1:p1", json!({ "task_id": "t-1", "pane_id": "w1:p1" }));
        store.set_claim("t-1", json!({ "agent_id": "a-1", "claimed_at": "2026-10-01T00:00:01Z" }));

        let place = Twinned(Default::default());
        let code = place_work(&place, &store, &Args::synth("spawn", &["t-1"], &[]));
        assert_eq!(code, 1, "the second start is refused");
        assert_eq!(*place.0.borrow(), vec!["w9:p2".to_string()], "the second seat, and only it, was ended");
        assert_eq!(store.panes_for_task("t-1"), vec!["w1:p1".to_string()], "one seat stays bound");
        assert!(store.claims().contains_key("t-1"), "the claim is its holder's still");
        let log = std::fs::read_to_string(store.root.join("tasks").join("t-1.md")).unwrap_or_default();
        assert!(log.contains("a second start came up as w9:p2 while w1:p1 held the claim"), "{log}");

        // The holder is not standing: nothing to double, so the guard stands aside.
        let gone = |_: &str| false;
        assert_eq!(standing_twin(&store, "t-1", "w9:p2", &gone), None);
        let there = |s: &str| s == "w1:p1";
        assert_eq!(standing_twin(&store, "t-1", "w9:p2", &there).as_deref(), Some("w1:p1"));
        assert_eq!(standing_twin(&store, "t-1", "w1:p1", &there), None, "a seat is not its own twin");

        let _ = std::fs::remove_dir_all(&store.root);
    }

    /// A spawn asks for the screen only when somebody asked for it.
    ///
    /// *Asks*, and the distinction is load-bearing: the ask is honoured all the
    /// way down and the screen moves anyway, because the panel installed into
    /// the new workspace swaps a pane and `pane.swap` focuses unconditionally.
    /// That is `fork-002` and it cannot be tested here — this test owns what
    /// wsp requests, which is the only half wsp decides.
    ///
    /// This line read `!args.has("no-focus")` until 2026-08-17, so the screen
    /// moved onto every new seat unless the caller remembered to say otherwise —
    /// and `spawn` is run by the queue as much as by hand, which made a batch
    /// started overnight a sequence of jumps away from whatever was being read.
    /// backend's `workspace.create` defaults `focus` to false and [`Order::show`]
    /// says the same, so the flip is wsp stopping opting in rather than a new
    /// rule. `--no-focus` still parses, and now names the default.
    #[test]
    fn a_spawn_leaves_the_screen_where_it_was_unless_asked() {
        let _guard = no_backend();
        let store = seat("focus");
        store.save_project(&Project::new("robustness")).unwrap();

        let shown = |flags: &[(&str, &str)]| {
            let mut f = vec![("project", "robustness")];
            f.extend_from_slice(flags);
            let place = Opens(std::cell::RefCell::new(Vec::new()));
            place_work(&place, &store, &Args::synth("spawn", &[], &f));
            let show = place.0.borrow().first().map(|o| o.show);
            show.expect("nothing was opened")
        };

        assert!(!shown(&[]), "a spawn with no opinion took the screen");
        assert!(shown(&[("focus", "true")]), "--focus asked and was not obeyed");
        assert!(!shown(&[("no-focus", "true")]), "--no-focus asks for what already happens");

        let _ = std::fs::remove_dir_all(&store.root);
    }

    /// A backend that answers `stop` however the test needs, and nothing else.
    ///
    /// In-process rather than the fake behind a socket, and for the reason the
    /// fake's own docs record: `stop` and the arrange port's close are the same
    /// backend method, so a socket can see that a pane was taken away and cannot
    /// see which verb meant it. What is under test here is the *order* — which
    /// half ran, and what survived the other half failing — and that is a
    /// question about wsp, not about a wire.
    struct Ends {
        snub: Option<Refusal>,
        asked: std::cell::RefCell<Vec<Seat>>,
    }

    impl Ends {
        fn ok() -> Ends {
            Ends { snub: None, asked: std::cell::RefCell::new(Vec::new()) }
        }
        fn refusing(snub: Refusal) -> Ends {
            Ends { snub: Some(snub), asked: std::cell::RefCell::new(Vec::new()) }
        }
    }

    impl Place for Ends {
        fn stop(&self, seat: &Seat) -> crate::place::Result<()> {
            self.asked.borrow_mut().push(seat.clone());
            match &self.snub {
                Some(r) => Err(r.clone()),
                None => Ok(()),
            }
        }
        // Loudly rather than politely: a despawn that opened a seat or told an
        // agent something would be a defect these tests exist to notice.
        fn open(&self, _: &Order) -> crate::place::Result<Seat> {
            panic!("despawn does not open seats")
        }
        fn start(&self, _: &Seat, _: &Agent) -> crate::place::Result<()> {
            panic!("despawn does not start agents")
        }
        fn tell(&self, _: &Seat, _: &str) -> crate::place::Result<Delivery> {
            panic!("despawn does not talk to agents")
        }
        fn state(&self, _: &Seat) -> crate::place::Result<State> {
            panic!("despawn does not ask how the work is going")
        }
        fn census(&self) -> crate::place::Result<crate::place::Census> {
            panic!("despawn is about one seat")
        }
        fn watch(&self, _: &mut dyn FnMut(crate::place::Event) -> bool) -> crate::place::Result<()> {
            panic!("despawn does not wait for anything")
        }
        // Which seat this is arrives as an argument to `end_work`, deliberately:
        // see `a_despawn_will_not_end_the_seat_it_is_running_in`.
        fn here(&self) -> Option<Seat> {
            panic!("despawn is told which seat it is running in")
        }
    }

    /// A task somebody is working: the task, the binding that names the seat, and
    /// the claim the binding stands for.
    fn working(store: &Store, task: &str, seat: &str) {
        let mut t = crate::model::Task::new("stop, and the claim with it", task);
        t.project = Some("robustness".into());
        t.status_raw = "doing".into();
        store.save_task(&t).unwrap();
        store.set_binding(seat, json!({ "task_id": task, "pane_id": seat, "workspace_id": "w1" }));
        store.set_claim(
            task,
            json!({ "workspace_id": "w1", "workspace_label": "robustness/095", "cwd": "/tmp" }),
        );
    }

    /// Nothing in these tests may reach a backend, and one of them would: `release`
    /// re-syncs on its way out, and this machine has a live backend with real
    /// workspaces in it. A socket path that answers nothing makes every call fail
    /// at once rather than pushing a fixture's metadata onto somebody's pane.
    /// An empty store comes with it, on the same argument one step further out:
    /// a store these tests did not write is a store somebody else did, and
    /// `place_work` reads one — see [`crate::util::isolated`].
    fn no_backend() -> util::Isolated {
        let env = util::isolated("spawn-no-backend");
        std::env::set_var("WSP_BACKEND_SOCKET_PATH", "/nonexistent/wsp-despawn-tests.sock");
        env
    }

    /// The tidying half, stubbed, and what each test asserts instead.
    ///
    /// [`swept_up`] is the only part of `despawn` that needs a git repository
    /// and a live backend, and the tests below are about the *ordering* — stop,
    /// release, then tidy — and about what is reported. Reaching the real one
    /// here would run `git worktree remove` in whatever tree the test runner is
    /// standing in, which is somebody's actual work. What it did is recorded so
    /// the one thing worth asserting about it can be: that it ran last, and only
    /// on an ending that got that far.
    #[derive(Default)]
    struct Tidied(std::cell::RefCell<Vec<(String, Option<String>)>>);

    impl Tidied {
        fn f(&self) -> impl Fn(&Seat, Option<&str>, Option<&str>) -> Leftovers + '_ {
            |seat: &Seat, task: Option<&str>, _ws: Option<&str>| {
                self.0.borrow_mut().push((seat.as_str().to_string(), task.map(String::from)));
                Leftovers { tree: Tree::Absent, legs: Vec::new(), builds: Vec::new(), far: None }
            }
        }
    }

    /// The `despawn … by` lines in `cycle.log`, without their stamps.
    fn despawn_lines(store: &Store) -> Vec<String> {
        let log = std::fs::read_to_string(store.state_file("cycle.log")).unwrap_or_default();
        log.lines().map(|l| l[21..].to_string()).filter(|l| l.starts_with("despawn ") && l.contains(" by ")).collect()
    }

    /// **The decision this task was opened for.** A seat that will not close
    /// keeps its claim.
    ///
    /// The two failures are not comparable, which is why the order is not a
    /// matter of taste: work that looks unowned while an agent is still standing
    /// in it is handed to a second agent by the next `claim` — that guard reads
    /// bindings, so releasing first blinds it — and two agents in one tree is the
    /// failure this whole store is arranged against. A claim left over a closed
    /// seat is residue `reconcile --reap` already sweeps.
    #[test]
    fn a_seat_that_will_not_close_keeps_its_claim() {
        let _env = no_backend();
        let store = seat("stop-refused");
        working(&store, "t-260816-095", "w1:p1");

        let place = Ends::refusing(Refusal::Backend("pane is not going anywhere".into()));
        let tidied = Tidied::default();
        let code = end_work(&place, &store, &Args::synth("despawn", &["095"], &[]), Caller::default(), &tidied.f());

        assert_eq!(code, 1, "a despawn that ended nothing must not report success");
        assert_eq!(place.asked.borrow().len(), 1, "it did try");
        assert!(store.claims().contains_key("t-260816-095"), "the claim went with the agent still there");
        assert!(store.bindings().contains_key("w1:p1"), "and so did the binding");
        assert!(tidied.0.borrow().is_empty(), "a seat still standing keeps its tree too");
        assert_eq!(despawn_lines(&store), Vec::<String>::new(), "a failed stop is no ending");

        let _ = std::fs::remove_dir_all(&store.root);
    }

    /// A manager-hosted place: its `end` is the one asked (not a backend found
    /// by `locate_seat`), and it says what the manager ended or why it could not.
    struct Managed(std::cell::RefCell<Vec<Seat>>, crate::place::Result<Vec<u32>>);

    impl Place for Managed {
        fn hosted(&self) -> bool {
            true
        }
        fn stop(&self, _: &Seat) -> crate::place::Result<()> {
            panic!("a hosted despawn asks `end`, which names the pids")
        }
        fn end(&self, seat: &Seat) -> crate::place::Result<Vec<u32>> {
            self.0.borrow_mut().push(seat.clone());
            self.1.clone()
        }
        fn open(&self, _: &Order) -> crate::place::Result<Seat> {
            panic!("despawn does not open seats")
        }
        fn start(&self, _: &Seat, _: &Agent) -> crate::place::Result<()> {
            panic!("despawn does not start agents")
        }
        fn tell(&self, _: &Seat, _: &str) -> crate::place::Result<Delivery> {
            panic!("despawn does not talk to agents")
        }
        fn state(&self, _: &Seat) -> crate::place::Result<State> {
            panic!("despawn does not poll")
        }
        fn census(&self) -> crate::place::Result<crate::place::Census> {
            panic!("despawn is about one seat")
        }
        fn watch(&self, _: &mut dyn FnMut(crate::place::Event) -> bool) -> crate::place::Result<()> {
            panic!("despawn does not wait for anything")
        }
        fn here(&self) -> Option<Seat> {
            None
        }
    }

    /// Under `WSP_HOST=manager` a despawn asks the hosted place to end the seat
    /// and goes on as before once the manager has answered; a manager that is
    /// silent keeps the claim and says so, and is no success.
    #[test]
    fn despawn_under_a_manager_asks_the_manager_and_a_silent_one_keeps_the_claim() {
        let _env = no_backend();
        let store = seat("managed-stop");
        working(&store, "t-260816-095", "w1:p1");
        let args = Args::synth("despawn", &["095"], &[]);

        let silent = Managed(Default::default(), Err(Refusal::Unreachable("host silent: no seat.stopped for w1:p1".into())));
        let tidied = Tidied::default();
        assert_eq!(end_work(&silent, &store, &args, Caller::default(), &tidied.f()), 1);
        assert_eq!(silent.0.borrow().len(), 1, "it asked the manager");
        assert!(store.claims().contains_key("t-260816-095"), "a seat the manager did not end keeps its claim");
        assert!(tidied.0.borrow().is_empty());

        let heard = Managed(Default::default(), Ok(vec![4242, 4243]));
        assert_eq!(end_work(&heard, &store, &args, Caller::default(), &tidied.f()), 0);
        assert_eq!(heard.0.borrow().len(), 1);
        assert!(!store.claims().contains_key("t-260816-095"), "the manager ended it, so the claim was released");

        let _ = std::fs::remove_dir_all(&store.root);
    }

    /// `wsp-582`: a row closed with its seat up has no binding and no claim, and
    /// `wsp despawn <row>` used to exit 2 on "nothing is working". It ends the seat
    /// `worked` names — a far one too — and the row's log says so; a seat that is
    /// not standing is refused in words that say it is not done.
    #[test]
    fn despawn_of_a_done_row_ends_its_last_seat_and_names_it_in_the_log() {
        let _env = no_backend();
        let store = seat("closed-row");
        working(&store, "t-260816-095", "w1:p1");
        // What `wsp done` leaves: the claim and the binding gone, the worked record kept.
        let (_, ended) = cmd_agent::release_pane(&store, "w1:p1");
        assert_eq!(ended.as_deref(), Some("t-260816-095"));
        store.set_worked("t-260816-095", json!({ "workspace_id": "cpd-3986@eds", "reason": "done" }));
        let mut t = store.task("t-260816-095").unwrap();
        t.set_status(crate::model::Status::Done);
        store.save_task(&t).unwrap();

        let args = Args::synth("despawn", &["t-260816-095"], &[]);
        // Not standing: refused, and the refusal says nothing was ended and gives the --pane form.
        let place = Ends::ok();
        let tidied = Tidied::default();
        let none = Caller { live: Some(|_| false), ..Caller::default() };
        assert_eq!(end_work(&place, &store, &args, none, &tidied.f()), 2);
        assert!(place.asked.borrow().is_empty());
        let index = Index::new(store.projects());
        let why = seat_of(&store, &args, &index, Some(|_| false)).unwrap_err();
        assert!(why.contains("NOT despawned") && why.contains("--pane cpd-3986@eds"), "{why}");

        // Standing: ended, tidied, and logged on the row.
        let up = Caller { live: Some(|s| s == "cpd-3986@eds"), ..Caller::default() };
        assert_eq!(end_work(&place, &store, &args, up, &tidied.f()), 0);
        assert_eq!(place.asked.borrow().iter().map(|s| s.as_str().to_string()).collect::<Vec<_>>(), vec!["cpd-3986@eds"]);
        assert_eq!(tidied.0.borrow()[0], ("cpd-3986@eds".to_string(), Some("t-260816-095".to_string())));
        let log = store.task("t-260816-095").unwrap().body;
        assert!(log.contains("ended cpd-3986@eds, which was still running after the row closed"), "{log}");

        let _ = std::fs::remove_dir_all(&store.root);
    }

    /// The other half of the direction's question: ending a seat ends the
    /// **claim**, not only the binding.
    ///
    /// A pane exiting is an accident of process lifetime and leaves the intent
    /// standing; this is a decision, so it ends the way `release` does and leaves
    /// the same record — a `worked` row saying who had it and for how long, and a
    /// line in the task's log. The status stays `doing`, because work with nobody
    /// on it is a true and useful state.
    #[test]
    fn ending_a_seat_ends_the_claim_and_leaves_the_record_a_release_leaves() {
        let _env = no_backend();
        let store = seat("stop-ok");
        working(&store, "t-260816-095", "w1:p1");

        let place = Ends::ok();
        let tidied = Tidied::default();
        let code = end_work(&place, &store, &Args::synth("despawn", &["095"], &[]), Caller::default(), &tidied.f());

        assert_eq!(code, 0);
        assert_eq!(place.asked.borrow().as_slice(), &[Seat::new("w1:p1")], "the bound seat");
        assert!(!store.claims().contains_key("t-260816-095"), "the claim outlived the seat");
        assert!(!store.bindings().contains_key("w1:p1"));
        assert!(store.worked().contains_key("t-260816-095"), "no trace of who had it");
        let t = store.task("t-260816-095").expect("the task");
        assert_eq!(t.status_raw, "doing", "work nobody is on is still work");
        assert!(t.body.contains("released"), "the log should say it was put down:\n{}", t.body);
        assert_eq!(
            tidied.0.borrow().as_slice(),
            &[("w1:p1".to_string(), Some("t-260816-095".to_string()))],
            "the tree is tidied last, and named by the task the release ended"
        );

        let _ = std::fs::remove_dir_all(&store.root);
    }

    /// `wsp-649`: a despawn closes the seat's agent record with an end, and the
    /// pass's levels about the seat and its row go from the ledger and the spool.
    #[test]
    fn despawn_ends_the_agent_record_and_drops_what_the_pass_held_for_the_seat() {
        let _env = no_backend();
        let store = seat("stop-649");
        working(&store, "t-260816-095", "w1:p1");
        store.set_agent("a-1", json!({ "seat": "w1:p1", "started": "2026-11-15T00:00:00Z" }));
        let stall = crate::cmd_watch::Signal::new(
            crate::cmd_watch::Kind::NeedsAPerson,
            "t-260816-095",
            "w1:p1 · no turn running",
        );
        let mut rec = json!({ "ledger": {}, "build": crate::base::stamp::build_stamp(), "pid": 0 });
        let mut v = stall.json();
        v["since"] = json!(0);
        v["told"] = json!(true);
        rec["ledger"][stall.key()] = v;
        store.set_watch("daemon", rec);

        let place = Ends::ok();
        let tidied = Tidied::default();
        assert_eq!(end_work(&place, &store, &Args::synth("despawn", &["095"], &[]), Caller::default(), &tidied.f()), 0);

        assert!(store.agents_held()["a-1"]["ended"].is_string(), "the record kept an agent that is gone");
        assert!(store.watches()["daemon"]["ledger"].as_object().unwrap().is_empty(), "the stall outlived the seat");
        let _ = std::fs::remove_dir_all(&store.root);
    }

    /// wsp-094: `wsp despawn --pane <seat> --force` on a seat a machine
    /// restart left (its manager runs no such seat) used to answer "already
    /// gone" and change nothing, and `wip` went on drawing it. Its record now
    /// says it ended, and `wip` through the API stops drawing it — even with
    /// its agent on record, which alone keeps a gone seat drawn for a day.
    #[test]
    fn despawn_of_a_seat_a_restart_left_ends_its_record_and_wip_stops_drawing_it() {
        use wsp_store_contract as c;
        let _env = no_backend();
        let store = seat("stop-restart");
        let mut state = c::State::default();
        let mut gone = c::Seat {
            id: c::SeatId("cpd-1000".into()),
            machine: c::MachineName("here".into()),
            kind: "claude".into(),
            model: None,
            state: c::SeatState::Gone,
            before_lost: None,
            row: None,
            attempt: 0,
            pid: Some(19479),
            fields: Default::default(),
        };
        gone.fields.insert(crate::mirror::AGENT.into(), r#"{"kind":"claude","name":"t-1","args":[]}"#.into());
        state.seats.insert(gone.id.clone(), gone);
        let drawn = |store: &Store| crate::cmd_agent::Wip::from_api(store, &state).agents.iter().any(|s| s.seat.as_str() == "cpd-1000");
        assert!(drawn(&store), "gone a moment ago with its agent on record is still drawn");

        let place = Ends::refusing(Refusal::NoSeat(Seat::new("cpd-1000")));
        let tidied = Tidied::default();
        let args = Args::synth("despawn", &[], &[("pane", "cpd-1000"), ("force", "")]);
        assert_eq!(end_work(&place, &store, &args, Caller::default(), &tidied.f()), 0);

        assert!(store.spawned()["cpd-1000"]["ended"]["at"].is_i64(), "{:?}", store.spawned());
        assert!(!drawn(&store), "despawned and holding nothing: not drawn");
        let _ = std::fs::remove_dir_all(&store.root);
    }

    /// A seat that had already gone still ends the claim, and this is the case
    /// the verb is most needed for.
    ///
    /// An agent whose backend crashed under it leaves exactly this: no seat, and
    /// a claim. Treating `NoSeat` as a failure would leave the one command that
    /// ends a claim unable to end the claims that most need ending — and the
    /// residue would be swept by a reaper instead, which is a person noticing
    /// later rather than a verb doing what it was asked.
    #[test]
    fn a_seat_that_was_already_gone_still_ends_the_claim() {
        let _env = no_backend();
        let store = seat("stop-gone");
        working(&store, "t-260816-095", "w1:p1");

        let place = Ends::refusing(Refusal::NoSeat(Seat::new("w1:p1")));
        let tidied = Tidied::default();
        let code = end_work(&place, &store, &Args::synth("despawn", &["095"], &[]), Caller::default(), &tidied.f());

        assert_eq!(code, 0);
        assert!(!store.claims().contains_key("t-260816-095"));

        // A backend that did not answer is not the same sentence, and must not
        // release: silence is not evidence that the seat is gone.
        working(&store, "t-260816-094", "w1:p2");
        let quiet = Ends::refusing(Refusal::Unreachable("no socket".into()));
        let untidied = Tidied::default();
        assert_eq!(end_work(&quiet, &store, &Args::synth("despawn", &["094"], &[]), Caller::default(), &untidied.f()), 1);
        assert!(untidied.0.borrow().is_empty(), "an ending that released nothing must not remove a tree");
        assert!(store.claims().contains_key("t-260816-094"), "released on a backend's silence");

        let _ = std::fs::remove_dir_all(&store.root);
    }

    /// Which seat a despawn is about, and the two ways there is not one.
    ///
    /// A claim names a workspace and a binding names a seat, so a task whose
    /// binding was lost — a backend restart, and the claim is the half that
    /// survives — cannot be resolved to a seat by anything in the port. Said
    /// with the command that rebuilds the binding, rather than guessed at.
    #[test]
    fn a_task_whose_seat_is_unknown_is_told_what_would_find_it() {
        let _env = no_backend();
        let store = seat("stop-unbound");
        let index = Index::new(store.projects());
        working(&store, "t-260816-095", "w1:p1");

        let of = |a: &Args| seat_of(&store, a, &index, None);
        assert_eq!(
            of(&Args::synth("despawn", &["095"], &[])).unwrap(),
            (Seat::new("w1:p1"), Some("t-260816-095".into()))
        );
        // Named directly, the seat is whatever was said — including one no
        // binding knows about, which is how a stray agent is ended.
        assert_eq!(
            of(&Args::synth("despawn", &[], &[("pane", "w9:p9")])).unwrap(),
            (Seat::new("w9:p9"), None)
        );

        store.clear_binding("w1:p1");
        let err = of(&Args::synth("despawn", &["095"], &[])).unwrap_err();
        assert!(err.contains("wsp reconcile"), "the way back is not named: {err}");

        store.clear_claim("t-260816-095");
        let err = of(&Args::synth("despawn", &["095"], &[])).unwrap_err();
        assert!(err.contains("nothing is working"), "{err}");

        let err = of(&Args::synth("despawn", &[], &[])).unwrap_err();
        assert!(err.contains("usage"), "{err}");

        let _ = std::fs::remove_dir_all(&store.root);
    }

    /// An agent cannot despawn itself, and the refusal is the ordering decision
    /// showing its edge.
    ///
    /// Stopping first means the process dies partway through, before the claim is
    /// released — so the one seat this verb must not touch is the one it is
    /// running in. `wsp release` is the verb for putting your own work down, and
    /// saying so is more use than saying no.
    ///
    /// Which seat this is arrives as an argument, so this asserts the behaviour
    /// without exporting `WSP_BACKEND_PANE_ID` for every other test in the process to
    /// trip over; see [`end_work`].
    #[test]
    fn a_despawn_will_not_end_the_seat_it_is_running_in() {
        let _env = no_backend();
        let store = seat("stop-self");
        working(&store, "t-260816-095", "w1:p1");

        let place = Ends::ok();
        let tidied = Tidied::default();
        let code = end_work(&place, &store, &Args::synth("despawn", &["095"], &[]), Caller { pane: Some("w1:p1"), ..Caller::default() }, &tidied.f());

        assert_eq!(code, 2);
        assert!(place.asked.borrow().is_empty(), "it asked the backend to end this pane");
        assert!(store.claims().contains_key("t-260816-095"), "and it dropped its own claim");
        assert_eq!(despawn_lines(&store), Vec::<String>::new(), "a refusal is no ending");

        let _ = std::fs::remove_dir_all(&store.root);
    }

    /// `wsp-1144`: a governing seat is refused without `--force` and leaves no
    /// line; the ending that goes through leaves one.
    #[test]
    fn only_a_despawn_that_happened_writes_its_line() {
        let _env = no_backend();
        let store = seat("despawn-line");
        working(&store, "t-260816-095", "w1:p1");
        cmd_govern::take(&store, "core", "w1", "w1:p1").unwrap();
        let place = Ends::ok();
        let tidied = Tidied::default();
        let ending = Args::synth("despawn", &[], &[("pane", "w1:p1")]);
        assert_eq!(end_work(&place, &store, &ending, Caller::default(), &tidied.f()), 1);
        assert_eq!(despawn_lines(&store), Vec::<String>::new());

        let forced = Args::synth("despawn", &[], &[("pane", "w1:p1"), ("force", "true")]);
        assert_eq!(end_work(&place, &store, &forced, Caller::default(), &tidied.f()), 0);
        assert_eq!(despawn_lines(&store), ["despawn w1:p1 (t-260816-095) by a caller outside any seat"]);

        let _ = std::fs::remove_dir_all(&store.root);
    }

    /// A local seat is refused `--lost`, with the claim where it was.
    #[test]
    fn despawn_lost_refuses_a_local_seat() {
        let _env = no_backend();
        let store = seat("despawn-lost");
        working(&store, "t-260816-096", "w1:p2");

        let local = despawn_lost(&store, &Args::synth("despawn", &["096"], &[("lost", "true")]), Caller::default());
        assert_eq!(local, 2, "a local seat is refused");
        assert!(store.claims().contains_key("t-260816-096"), "and its claim stays");
        assert!(store.bindings().contains_key("w1:p2"));
        assert_eq!(despawn_lines(&store), Vec::<String>::new());

        let _ = std::fs::remove_dir_all(&store.root);
    }

    /// `wsp-411`: the body `--lost` shares with the daemon's expiry pass lets go of a
    /// far seat's row — claim and binding gone, row todo with the reason as its one
    /// log line, worktree untouched, the far copy in the machine's notes — and the
    /// verb, which refuses a local seat, releases a far one through it.
    #[test]
    fn despawn_lost_releases_a_far_seat_through_release_lost() {
        let _env = no_backend();
        let store = seat("despawn-lost-far");
        let mut m = crate::model::Machine::new("mb2", "mb2");
        m.exec_dir = "/far/exec".into();
        store.save_machine(&m).unwrap();
        let dir = store.state.join("compound-seats").join("cpd-far");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("seat.json"), json!({ "machine": "mb2" }).to_string()).unwrap();
        working(&store, "t-260816-095", "cpd-far");
        let tree = store.root.join("tree-095");
        std::fs::create_dir_all(&tree).unwrap();
        std::fs::write(tree.join("checkpoint"), "x").unwrap();

        let far = despawn_lost(&store, &Args::synth("despawn", &["095"], &[("lost", "true")]), Caller::default());
        assert_eq!(far, 0);
        assert_eq!(despawn_lines(&store), ["despawn cpd-far (t-260816-095) by a caller outside any seat [--lost, with mb2]"]);
        assert!(!store.claims().contains_key("t-260816-095"), "the claim is released");
        assert!(store.panes_for_task("t-260816-095").is_empty());
        let row = store.task("t-260816-095").unwrap();
        assert_eq!(row.status(), crate::model::Status::Todo);
        let log = row.section("Log").unwrap_or_default();
        assert_eq!(log.lines().filter(|l| l.contains("lost with mb2")).count(), 1, "{log}");
        assert!(tree.join("checkpoint").exists(), "the worktree is kept");
        let body = store.machine("mb2").unwrap().body;
        assert!(body.contains("/far/exec/trees/t-260816-095") && body.contains("never read"), "{body}");

        assert!(release_lost(&store, "t-260816-095", "again").is_err(), "nothing holds it now");

        let _ = std::fs::remove_dir_all(&store.root);
    }

    /// A seat on a machine, working `task`.
    fn working_far(store: &Store, task: &str, seat: &str) {
        let dir = store.state.join("compound-seats").join(seat);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("seat.json"), json!({ "machine": "mb2" }).to_string()).unwrap();
        working(store, task, seat);
    }

    /// `wsp-1147`: `--lost` is refused to whoever a plain despawn of that seat
    /// is refused to, and the claim stays; the governor of the row's list
    /// releases it.
    #[test]
    fn despawn_lost_passes_the_gate_a_plain_despawn_does() {
        let _env = no_backend();
        let store = seat("despawn-lost-gate");
        working_far(&store, "t-260816-095", "cpd-far");
        let mut w = crate::model::Worklist::new("run", "r");
        w.set_groups(&[crate::model::Group { members: vec!["t-260816-095".into()], ..Default::default() }]);
        w.set_status(crate::model::WorklistStatus::Running);
        store.save_worklist(&w).unwrap();
        let args = Args::synth("despawn", &["095"], &[("lost", "true")]);
        let kept = |who: &str| {
            assert!(store.claims().contains_key("t-260816-095"), "{who}: the claim was released");
            assert!(store.bindings().contains_key("cpd-far"), "{who}: the binding was released");
            assert_eq!(despawn_lines(&store), Vec::<String>::new(), "{who}");
        };

        let member = Caller { pane: Some("w9:p1"), bound: true, ..Caller::default() };
        assert_eq!(despawn_lost(&store, &args, member), 2);
        kept("a member");
        let elsewhere = Caller { pane: Some("w9:p3"), governs: Some("other"), ..Caller::default() };
        assert_eq!(despawn_lost(&store, &args, elsewhere), 2);
        kept("another list's governor");
        // A successor whose slot has not moved yet.
        store.set_handover("core", json!({ "from": "cpd-far", "to": "w9:p2" }));
        let early = Caller { pane: Some("w9:p2"), bound: true, ..Caller::default() };
        assert_eq!(despawn_lost(&store, &args, early), 1);
        kept("an early successor");

        let governor = Caller { pane: Some("w9:p4"), governs: Some("run"), ..Caller::default() };
        assert_eq!(despawn_lost(&store, &args, governor), 0);
        assert!(!store.claims().contains_key("t-260816-095"), "the claim is released");
        assert!(store.panes_for_task("t-260816-095").is_empty());
        let lines = despawn_lines(&store);
        assert!(lines.len() == 1 && lines[0].ends_with("[--lost, with mb2]"), "{lines:?}");

        let _ = std::fs::remove_dir_all(&store.root);
    }

    /// `wsp-1149`: `--lost` wants `--force` for a far seat holding a governor
    /// slot, as a plain despawn does, and the claim stays until it is given.
    #[test]
    fn despawn_lost_wants_force_for_a_seat_holding_a_governor_slot() {
        let _env = no_backend();
        let store = seat("despawn-lost-slot");
        working_far(&store, "t-260816-095", "cpd-far");
        store.set_governor("core", json!({ "workspace": "cpd-far", "pane": "cpd-far" }));

        let args = Args::synth("despawn", &["095"], &[("lost", "true")]);
        assert_eq!(despawn_lost(&store, &args, Caller::default()), 1);
        assert!(store.claims().contains_key("t-260816-095"), "the claim was released");
        assert!(store.bindings().contains_key("cpd-far"), "the binding was released");
        assert_eq!(despawn_lines(&store), Vec::<String>::new());

        let forced = Args::synth("despawn", &["095"], &[("lost", "true"), ("force", "true")]);
        assert_eq!(despawn_lost(&store, &forced, Caller::default()), 0);
        assert!(!store.claims().contains_key("t-260816-095"), "the claim is released");
        assert!(store.panes_for_task("t-260816-095").is_empty());
        assert_eq!(despawn_lines(&store), ["despawn cpd-far (t-260816-095) by a caller outside any seat [--lost, with mb2]"]);

        let _ = std::fs::remove_dir_all(&store.root);
    }

    /// `wsp-1152`: a forced `--lost` on a governing seat, holding a row or
    /// none, vacates the slot and removes the scope's brief, and the slot reads
    /// as nobody's: the lost pane is not one the reconciler asks after.
    #[test]
    fn despawn_lost_vacates_the_governor_slot_and_removes_its_brief() {
        let _env = no_backend();
        for (tag, row) in [("despawn-lost-vacate", true), ("despawn-lost-vacate-bare", false)] {
            let store = seat(tag);
            working_far(&store, "t-260816-095", "cpd-far");
            if !row {
                store.clear_binding("cpd-far");
            }
            store.set_governor("core", json!({ "workspace": "cpd-far", "pane": "cpd-far", "model": "opus" }));
            let brief = brief_path(&store, "core");
            std::fs::create_dir_all(brief.parent().unwrap()).unwrap();
            std::fs::write(&brief, "govern core").unwrap();

            let refused = Args::synth("despawn", &[], &[("pane", "cpd-far"), ("lost", "true")]);
            assert_eq!(despawn_lost(&store, &refused, Caller::default()), 1);
            assert!(cmd_govern::seat_held("core", &store.governors()).is_some(), "{tag}");
            assert!(brief.exists(), "{tag}");

            let forced = Args::synth("despawn", &[], &[("pane", "cpd-far"), ("lost", "true"), ("force", "true")]);
            assert_eq!(despawn_lost(&store, &forced, Caller::default()), 0);
            let rec = store.governors().get("core").cloned().expect("the post stays");
            assert!(rec.get("vacated").is_some(), "{tag}: {rec}");
            assert!(rec.get("pane").is_none() && rec.get("workspace").is_none(), "{tag}: {rec}");
            assert_eq!(rec["last"]["model"], "opus", "{tag}: the successor's tier is kept");
            assert!(cmd_govern::seat_held("core", &store.governors()).is_none(), "{tag}: {rec}");
            assert!(cmd_govern::stood_at(&store.governors(), "core").is_none(), "{tag}: {rec}");
            assert!(!brief.exists(), "{tag}: the scope brief is removed");

            let _ = std::fs::remove_dir_all(&store.root);
        }
    }

    fn lose(store: &Store, why: Option<&str>) {
        let mut flags = vec![("pane", "cpd-far"), ("lost", "true"), ("force", "true")];
        flags.extend(why.map(|w| ("why", w)));
        assert_eq!(despawn_lost(store, &Args::synth("despawn", &[], &flags), Caller::default()), 0);
    }

    /// `wsp-1154`: a lost seat's ending is consumed, as a plain despawn's is.
    #[test]
    fn despawn_lost_clears_the_handover_naming_the_seat_and_no_other() {
        let _env = no_backend();
        let store = seat("despawn-lost-handover");
        working_far(&store, "t-260816-095", "cpd-far");
        store.set_handover("core", json!({ "from": "cpd-far" }));
        store.set_handover("other", json!({ "from": "cpd-else" }));

        lose(&store, None);
        let left = store.handovers();
        assert!(!left.contains_key("core"), "{left:?}");
        assert_eq!(left["other"]["from"], "cpd-else", "{left:?}");
        let _ = std::fs::remove_dir_all(&store.root);
    }

    /// `wsp-1154`: the agent and seat records get their end, and `--why` is on
    /// the row's log.
    #[test]
    fn despawn_lost_ends_the_seats_records_and_logs_the_reason() {
        let _env = no_backend();
        let store = seat("despawn-lost-records");
        working_far(&store, "t-260816-095", "cpd-far");
        let agent = store.agent_for_seat("cpd-far");
        assert_eq!(store.agent_in_seat("cpd-far"), Some(agent));

        lose(&store, Some("the box burned"));
        assert_eq!(store.agent_in_seat("cpd-far"), None);
        let spawned = store.spawned();
        assert!(spawned["cpd-far"].get("ended").is_some(), "{spawned:?}");
        let log = store.task("t-260816-095").unwrap().section("Log").unwrap_or_default().to_string();
        assert!(log.contains("lost cpd-far: the box burned"), "{log}");
        assert!(!log.contains(crate::cycle::RESEAT_ASKED), "{log}");
        let _ = std::fs::remove_dir_all(&store.root);
    }

    /// `wsp-1154`: a seat that held no claim has its leg's brief removed.
    #[test]
    fn despawn_lost_removes_the_briefs_of_a_leg_it_ran() {
        let _env = no_backend();
        let store = seat("despawn-lost-leg-brief");
        working_far(&store, "t-260816-095", "cpd-far");
        store.clear_binding("cpd-far");
        let mut t = store.task("t-260816-095").unwrap();
        let leg = crate::legs::Leg { pane: Some("cpd-far".into()), ..crate::legs::Leg::pending("scout", "look") };
        crate::legs::write(&mut t, &[leg]);
        store.save_task(&t).unwrap();
        let brief = brief_path(&store, "t-260816-095-scout");
        std::fs::create_dir_all(brief.parent().unwrap()).unwrap();
        std::fs::write(&brief, "scout").unwrap();

        lose(&store, None);
        assert!(!brief.exists());
        let _ = std::fs::remove_dir_all(&store.root);
    }

    /// `wsp-1154`: a second seat on a row that does not hold its claim is let
    /// go of alone, as under plain despawn: the row stays the holder's.
    #[test]
    fn despawn_lost_of_a_seat_without_the_claim_leaves_the_holder_its_row() {
        let _env = no_backend();
        let store = seat("despawn-lost-not-holder");
        working_far(&store, "t-260816-095", "cpd-far");
        // A second start of 095: `cpd-holds` has the claim, `cpd-far` does not.
        store.set_binding("cpd-holds", json!({ "task_id": "t-260816-095", "pane_id": "cpd-holds" }));
        let mut claim = store.claims()["t-260816-095"].clone();
        claim["agent_id"] = json!(store.agent_for_seat("cpd-holds"));
        store.set_claim("t-260816-095", claim);
        assert!(cmd_agent::claim_elsewhere(&store, "t-260816-095", "cpd-far").is_some(), "{:?}", store.claims());
        let brief = brief_path(&store, "t-260816-095");
        std::fs::create_dir_all(brief.parent().unwrap()).unwrap();
        std::fs::write(&brief, "work 095").unwrap();

        lose(&store, None);
        assert!(!store.bindings().contains_key("cpd-far"));
        assert!(store.bindings().contains_key("cpd-holds"));
        assert!(store.claims().contains_key("t-260816-095"));
        assert_eq!(store.task("t-260816-095").unwrap().status(), crate::model::Status::Doing);
        assert!(brief.exists(), "the holder's brief stays");
        let _ = std::fs::remove_dir_all(&store.root);
    }

    /// `wsp-1154`: the claim holder lost, with another seat bound to its row
    /// ahead of it: the claim goes with the seat named, not with the first.
    #[test]
    fn despawn_lost_releases_the_seat_named_not_the_first_bound() {
        let _env = no_backend();
        let store = seat("despawn-lost-named");
        working_far(&store, "t-260816-095", "cpd-far");
        store.set_binding("cpd-also", json!({ "task_id": "t-260816-095", "pane_id": "cpd-also" }));
        let mut claim = store.claims()["t-260816-095"].clone();
        claim["agent_id"] = json!(store.agent_for_seat("cpd-far"));
        store.set_claim("t-260816-095", claim);

        lose(&store, None);
        assert!(!store.bindings().contains_key("cpd-far"), "{:?}", store.bindings());
        assert!(store.bindings().contains_key("cpd-also"), "{:?}", store.bindings());
        assert!(!store.claims().contains_key("t-260816-095"));
        let _ = std::fs::remove_dir_all(&store.root);
    }

    /// `wsp-1154`: what the pass was saying about the lost seat is dropped.
    #[test]
    fn despawn_lost_drops_the_levels_about_the_seat() {
        use crate::attention::KEY;
        use crate::watch_levels::{Kind, Signal};
        let _env = no_backend();
        let store = seat("despawn-lost-levels");
        working_far(&store, "t-260816-095", "cpd-far");
        let stall = |row: &str, seat: &str| Signal::new(Kind::NeedsAPerson, row, &format!("{seat} · no turn running"));
        let mut ledger = serde_json::Map::new();
        for s in [stall("t-260816-095", "cpd-far"), stall("t-260816-096", "cpd-else")] {
            ledger.insert(s.key(), s.json());
        }
        store.set_watch(KEY, json!({ "ledger": ledger }));

        lose(&store, None);
        let left = store.watches()[KEY]["ledger"].as_object().unwrap().keys().cloned().collect::<Vec<_>>();
        assert_eq!(left, [stall("t-260816-096", "cpd-else").key()]);
        let _ = std::fs::remove_dir_all(&store.root);
    }

    /// `wsp-1154`: a lost verifier's or piece's brief goes, and a verifier's
    /// reason is logged on the member it read.
    #[test]
    fn despawn_lost_removes_a_verifiers_and_a_pieces_brief() {
        let _env = no_backend();
        let store = seat("despawn-lost-verify-brief");
        working_far(&store, "t-260816-095", "cpd-far");
        store.clear_binding("cpd-far");
        let mut t = store.task("t-260816-095").unwrap();
        let pass = crate::verification::Pass { pane: Some("cpd-far".into()), ..crate::verification::Pass::opened(None, None) };
        crate::verification::write(&mut t, &[pass]);
        let piece = crate::pieces::Piece { pane: Some("cpd-far".into()), ..crate::pieces::Piece::pending(1, "types", 1) };
        crate::pieces::write(&mut t, &crate::pieces::Record { pieces: vec![piece], ..Default::default() });
        store.save_task(&t).unwrap();
        let briefs = ["t-260816-095-verify", "t-260816-095-1"].map(|s| brief_path(&store, s));
        std::fs::create_dir_all(briefs[0].parent().unwrap()).unwrap();
        for brief in &briefs {
            std::fs::write(brief, "read it").unwrap();
        }

        lose(&store, Some("gone"));
        assert!(briefs.iter().all(|b| !b.exists()), "{briefs:?}");
        let log = store.task("t-260816-095").unwrap().section("Log").unwrap_or_default().to_string();
        assert!(log.contains("lost cpd-far: gone"), "{log}");
        let _ = std::fs::remove_dir_all(&store.root);
    }

    /// `wsp-1154`: what a lost seat holding no claim asked is closed.
    #[test]
    fn despawn_lost_closes_what_the_seat_asked() {
        use crate::message::{self, Kind, Message, Party, Waiting};
        let _env = no_backend();
        let store = seat("despawn-lost-asked");
        working_far(&store, "t-260816-095", "cpd-far");
        store.clear_binding("cpd-far");
        let q = Message::question(Party::pane("cpd-far", ""), Kind::Note, "keep it?", Waiting::new("cpd-far", ""));
        message::raise(&store, &q).unwrap();

        lose(&store, None);
        let state = store.messages()[&q.id].state_raw.clone();
        assert_ne!(state, message::State::Open.as_str(), "{state}");
        let _ = std::fs::remove_dir_all(&store.root);
    }

    /// `wsp-1154`: a lost barrier check's brief goes and its entry says ended.
    #[test]
    fn despawn_lost_ends_the_barrier_check_it_ran() {
        let _env = no_backend();
        let store = seat("despawn-lost-check");
        working_far(&store, "t-260816-095", "cpd-far");
        store.clear_binding("cpd-far");
        let mut w = crate::model::Worklist::new("run", "r");
        w.set_groups(&[crate::model::Group { members: vec!["t-260816-095".into()], stop: "it builds".into(), ..Default::default() }]);
        w.set_status(crate::model::WorklistStatus::Running);
        store.save_worklist(&w).unwrap();
        assert!(crate::barrier::open(&store, &w, 1, None, None, &|_| false).is_some());
        let mut w = store.worklist(&w.id).unwrap();
        let mut groups = w.groups();
        groups[0].checks[0].pane = Some("cpd-far".into());
        w.set_groups(&groups);
        store.save_worklist(&w).unwrap();
        let brief = brief_path(&store, &crate::barrier::subject("run", 1));
        std::fs::create_dir_all(brief.parent().unwrap()).unwrap();
        std::fs::write(&brief, "check it").unwrap();

        lose(&store, None);
        assert!(!brief.exists());
        let check = store.worklist(&w.id).unwrap().groups()[0].checks[0].clone();
        assert!(check.standing().is_none(), "{:?}", check.ending);
        let _ = std::fs::remove_dir_all(&store.root);
    }

    /// `wsp-1154`: a row closed with the lost seat still bound names it.
    #[test]
    fn despawn_lost_logs_a_closed_row_it_still_held() {
        let _env = no_backend();
        let store = seat("despawn-lost-closed");
        working_far(&store, "t-260816-095", "cpd-far");
        let mut t = store.task("t-260816-095").unwrap();
        t.set_status(crate::model::Status::Done);
        store.save_task(&t).unwrap();

        lose(&store, None);
        let t = store.task("t-260816-095").unwrap();
        assert_eq!(t.status(), crate::model::Status::Done);
        assert!(t.body.contains("lost cpd-far, which still held the row after it closed"), "{}", t.body);
        let _ = std::fs::remove_dir_all(&store.root);
    }

    // ---- rotation ----------------------------------------------------------

    /// A backend that is not backend: answers every call with one fixture. That is
    /// everything a rotation asks of a live backend — one `pane.list`, so the
    /// successor's workspace id is readable (`place` has no word for a room),
    /// and whatever renames a moved slot triggers, whose answers nothing here
    /// reads. Same shape as backend's own tests' stand-in; private to that file,
    /// which is why this is written out.
    fn backend_stand_in(path: &std::path::Path, n: usize, reply: serde_json::Value) {
        use std::io::{BufRead, BufReader, Write};
        let _ = std::fs::remove_file(path);
        let listener = std::os::unix::net::UnixListener::bind(path).unwrap();
        std::thread::spawn(move || {
            for _ in 0..n {
                let Ok((stream, _)) = listener.accept() else { break };
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                if reader.read_line(&mut line).is_err() {
                    break;
                }
                let Ok(req) = serde_json::from_str::<serde_json::Value>(line.trim()) else {
                    continue;
                };
                let out = json!({ "id": req["id"], "result": reply });
                let mut stream = stream;
                let _ = stream.write_all(format!("{out}\n").as_bytes());
                let _ = stream.flush();
            }
        });
    }

    /// The pane the stand-in answers with: the successor's seat, in workspace
    /// `w9`. The room is what a moved slot is recorded against.
    fn successor_pane() -> serde_json::Value {
        json!({ "panes": [{
            "pane_id": "w9:p2", "workspace_id": "w9", "tab_id": "", "label": "",
            "agent": "", "agent_status": "", "cwd": "/", "title": "",
            "focused": false, "session_id": "", "agent_name": "",
        }] })
    }

    /// A backend that opens one seat, starts whatever it is told, delivers every
    /// sentence, and answers state off a script — the first readings popped in
    /// order, then the last held for ever. Idle first makes the agent ready;
    /// Working after it starts the turn.
    struct Seats {
        opened: std::cell::RefCell<Vec<Order>>,
        started: std::cell::Cell<u32>,
        /// Panes closed. `wsp-148`'s reseat is the one caller that stops a seat
        /// it opened itself — every other verb that closes one does so through
        /// `despawn`, which has its own test — so the counter exists for it.
        stopped: std::cell::Cell<u32>,
        /// Asked at the moment an agent is started. This is how the record-
        /// before-the-spawn ordering is *observed* rather than assumed: a test
        /// that only asserted the record afterwards would pass against a
        /// `rotate_as` that moved the slot at the end, which is exactly what the
        /// two rotations are for.
        at_start: Option<std::rc::Rc<dyn Fn()>>,
        /// The argv each agent was started on. `wsp-117` is a claim about this
        /// and not about a struct field, so the test that pins it reads here.
        agents: std::cell::RefCell<Vec<String>>,
        /// The key each agent was started under: what the manager's fold binds
        /// the seat to (`wsp-1036`).
        keys: std::cell::RefCell<Vec<Option<crate::place::Key>>>,
        told: std::cell::RefCell<Vec<String>>,
        states: std::cell::RefCell<std::collections::VecDeque<crate::place::Result<State>>>,
        last: crate::place::Result<State>,
        /// backend-shaped, with the seat in room `w9`; or compound-shaped, with
        /// no room above the seat, which is the port's default answer.
        rooms: bool,
        /// A backend that cannot say which room the seat is in at all —
        /// backend with its listing unanswered.
        lost: bool,
        /// The ids handed out, lowest free first, so an ended pane's id is the
        /// next answer (`wsp-768`). Empty is `w9:p2` every time.
        ids: Vec<&'static str>,
        held: std::cell::RefCell<Vec<String>>,
    }

    impl Seats {
        fn of(script: Vec<crate::place::Result<State>>) -> Seats {
            Seats {
                opened: std::cell::RefCell::new(Vec::new()),
                started: std::cell::Cell::new(0),
                stopped: std::cell::Cell::new(0),
                at_start: None,
                agents: std::cell::RefCell::new(Vec::new()),
                keys: std::cell::RefCell::new(Vec::new()),
                told: std::cell::RefCell::new(Vec::new()),
                last: script.last().cloned().unwrap_or(Ok(State::Unknown)),
                states: std::cell::RefCell::new(script.into()),
                rooms: true,
                lost: false,
                ids: Vec::new(),
                held: std::cell::RefCell::new(Vec::new()),
            }
        }
        fn roomless(script: Vec<crate::place::Result<State>>) -> Seats {
            Seats { rooms: false, ..Seats::of(script) }
        }
        /// Ask `f` every time an agent is started.
        fn watching(mut self, f: std::rc::Rc<dyn Fn()>) -> Seats {
            self.at_start = Some(f);
            self
        }
    }

    impl Place for Seats {
        fn open(&self, order: &Order) -> crate::place::Result<Seat> {
            self.opened.borrow_mut().push(order.clone());
            let mut held = self.held.borrow_mut();
            let free = self.ids.iter().find(|id| !held.iter().any(|h| h == *id));
            let id = free.copied().unwrap_or("w9:p2");
            held.push(id.to_string());
            Ok(Seat::new(id))
        }
        fn start(&self, _: &Seat, agent: &Agent) -> crate::place::Result<()> {
            self.agents.borrow_mut().push(agent.args.join(" "));
            self.keys.borrow_mut().push(agent.key.clone());
            if let Some(f) = &self.at_start {
                f();
            }
            self.started.set(self.started.get() + 1);
            Ok(())
        }
        fn tell(&self, _: &Seat, text: &str) -> crate::place::Result<Delivery> {
            self.told.borrow_mut().push(text.to_string());
            Ok(Delivery::Started)
        }
        fn state(&self, _: &Seat) -> crate::place::Result<State> {
            match self.states.borrow_mut().pop_front() {
                Some(s) => s,
                None => self.last.clone(),
            }
        }
        fn stop(&self, seat: &Seat) -> crate::place::Result<()> {
            self.stopped.set(self.stopped.get() + 1);
            self.held.borrow_mut().retain(|h| h != seat.as_str());
            Ok(())
        }
        fn census(&self) -> crate::place::Result<crate::place::Census> {
            // Empty rather than a panic, and `wsp-148` is why it is now reachable:
            // a reseat asks how to reach the agent it could not start, which is
            // `unreached` and which reads the census to name a handle. A rotation
            // never got here — nothing it does reports a seat it failed to fill,
            // because a seat it failed to fill is the caller's own.
            Ok(crate::place::Census::heard("", Vec::new()))
        }
        fn watch(&self, _: &mut dyn FnMut(crate::place::Event) -> bool) -> crate::place::Result<()> {
            panic!("rotation does not subscribe")
        }
        fn here(&self) -> Option<Seat> {
            panic!("rotation opens a seat rather than asking which one it is in")
        }
        fn room(&self, seat: &Seat) -> Option<String> {
            if self.lost {
                return None;
            }
            match self.rooms {
                true => Some("w9".into()),
                false => Some(seat.to_string()),
            }
        }
    }

    /// Step 4 as the tests see it: which scopes were handed their ending.
    /// `arrange_ending` itself would start a process that ends the seat the
    /// test runner is standing in.
    #[derive(Default)]
    struct Arranged(std::cell::RefCell<Vec<String>>);

    impl Arranged {
        fn f(&self) -> impl Fn(&str) -> Result<(), String> + '_ {
            |scope: &str| {
                self.0.borrow_mut().push(scope.to_string());
                Ok(())
            }
        }
    }

    /// For the rotations that must fail before step 4.
    fn ends_nobody(scope: &str) -> Result<(), String> {
        panic!("a rotation that did not move the {scope} seat arranged an ending")
    }

    /// The waits, on the tests' clock: nothing here sleeps. One poll of
    /// readiness, ten polls of confirmation, no start retries.
    fn handover_wait<'a>(clock: &'a util::Dial) -> Patience<'a> {
        Patience {
            ready: STEP,
            taken: TAKEN,
            nudges: PRESSES,
            poll: STEP,
            gone: GRACE,
            attempts: 0,
            backoff: STEP,
            steeper: 1,
            rearm: GRACE,
            clock,
        }
    }

    /// A store of its own plus the caller env, which rotation reads the way
    /// `govern` does: from backend's context variables. `WSP_SEAT_ID` is
    /// stripped rather than left alone (`compound-105`): `my_pane()` checks
    /// the supervisor's variable ahead of backend's, so a `cargo test` run
    /// inside a real compound seat — this one, for instance — would answer
    /// `here` with the outer seat and never reach the backend vars this test is
    /// actually about.
    fn rotating_as(tag: &str, ws: &str, pane: &str) -> (util::Isolated, Store) {
        let env = util::isolated(tag);
        std::env::set_var("WSP_BACKEND_WORKSPACE_ID", ws);
        std::env::set_var("WSP_BACKEND_PANE_ID", pane);
        std::env::remove_var("WSP_SEAT_ID");
        let store = Store::at(env.home(), env.state());
        store.ensure_dirs().unwrap();
        (env, store)
    }

    /// Cleared before any assertion can panic: these are process-wide, the
    /// isolation guard does not know them, and the test next door must not
    /// inherit this one's pane.
    fn stop_being_a_seat() {
        std::env::remove_var("WSP_BACKEND_WORKSPACE_ID");
        std::env::remove_var("WSP_BACKEND_PANE_ID");
    }

    // ---- a vacancy: the rotate path with no predecessor ----------------------

    /// A vacated slot on `core`, with the kind and tier the seat was running at.
    ///
    /// **A vacated record and not a filled one**, because that is what the
    /// reconciler finds: `reconcile` empties the occupancy of a governor whose
    /// pane is gone and leaves the way back under `last`. The reseat has to read
    /// its tier from *there*, which is the whole of `wsp-117`'s half that is not
    /// a re-opened decision.
    fn vacated_seat(tag: &str, model: &str, effort: &str) -> (util::Isolated, Store) {
        let (env, store) = rotating_as(tag, "w1", "w1:p9");
        rooted(&store, "core");
        cmd_govern::take(&store, "core", "w1", "w1:p9").unwrap();
        cmd_govern::note_started(&store, "core", "claude", Some(model), Some(effort));
        cmd_govern::vacate(&store, "core");
        stop_being_a_seat();
        (env, store)
    }

    /// **The kind is the seat's own, read from under `last`.** A dead governor
    /// is vacated before the reconciler looks, so its kind is nearly always
    /// there; reading the top level alone defaulted every reseat to `claude`,
    /// which moved an opencode run onto another agent without saying so.
    #[test]
    fn a_vacated_opencode_seat_is_reseated_as_opencode() {
        let (_env, store) = vacated_seat("reseat-kind", "", "");
        let mut rec = store.governors()["core"].clone();
        rec["last"]["kind"] = json!("opencode");
        store.set_governor("core", rec);
        let args = reseat_args(&store.governors(), "core");
        assert_eq!(args.get("kind").as_deref(), Some("opencode"), "the kind went under `last` with the rest of the seat");
    }

    // ---- wsp-197: a pane that has verified is never seated ------------------

    fn governors_bytes(store: &Store) -> Vec<u8> {
        std::fs::read(store.state_file("governors.json")).unwrap_or_default()
    }

    /// `spawn --govern` reaches the slot through `cmd_govern::take`, so a seat
    /// that has verified is refused there — verifying now, or verified and
    /// ended — before any agent is told it is a custodian, and governors.json
    /// is not touched. The third case is the control: the same spawn with no
    /// pass in that seat is seated, so the refusal is the pass and not the fake.
    #[test]
    fn a_govern_spawn_into_a_seat_that_has_verified_is_refused_before_an_agent_starts() {
        for (tag, pass) in [("now", Some(false)), ("earlier", Some(true)), ("never", None)] {
            let _guard = no_backend();
            std::env::remove_var("WSP_BACKEND_PANE_ID");
            std::env::remove_var("WSP_BACKEND_WORKSPACE_ID");
            let store = seat(&format!("govern-verifier-{tag}"));
            rooted(&store, "core");
            if let Some(finished) = pass {
                crate::cmd_govern::tests::verified_by(&store, "t-1", "w9:p1", finished);
            }
            store.set_governor("wsp", json!({ "workspace": "w1", "pane": "w1:p1" }));
            let before = governors_bytes(&store);

            let place = Started(std::cell::RefCell::new(Vec::new()), std::cell::RefCell::new(Vec::new()));
            let flags = [("project", "core"), ("govern", "true"), ("kind", "opencode")];
            let code = place_work(&place, &store, &Args::synth("spawn", &[], &flags));
            match pass {
                Some(_) => {
                    assert_eq!(code, 1, "{tag}");
                    assert!(place.0.borrow().is_empty(), "{tag}: an agent was started for a seat it was refused");
                    assert_eq!(governors_bytes(&store), before, "{tag}: governors.json moved");
                }
                None => {
                    assert_eq!(code, 0, "{tag}");
                    assert_eq!(store.governors()["core"]["pane"], "w9:p1", "{tag}: seated");
                }
            }
            let _ = std::fs::remove_dir_all(&store.root);
        }
    }

    /// `wsp-1195`: the first pane `spawn --govern` is handed has verified, so
    /// it takes a fresh one, seats the governor there and says both.
    #[test]
    fn a_govern_spawn_handed_a_barred_pane_seats_the_governor_on_a_fresh_one() {
        let _guard = no_backend();
        std::env::remove_var("WSP_BACKEND_PANE_ID");
        std::env::remove_var("WSP_BACKEND_WORKSPACE_ID");
        let store = seat("govern-barred-fresh");
        rooted(&store, "core");
        crate::cmd_govern::tests::verified_by(&store, "t-1", "w9:p1", true);

        let place = Seats { ids: vec!["w9:p1", "w9:p2"], ..Seats::of(vec![Ok(State::Idle), Ok(State::Working)]) };
        let flags = [("project", "core"), ("govern", "true"), ("kind", "claude")];
        let code = place_work(&place, &store, &Args::synth("spawn", &[], &flags));

        assert_eq!(code, 0);
        assert_eq!(store.governors()["core"]["pane"], "w9:p2", "the project has its governor");
        assert_eq!(place.started.get(), 1);
        assert_eq!(*place.held.borrow(), vec!["w9:p2".to_string()], "the barred pane is ended, the chosen one is not");
        let log = std::fs::read_to_string(store.state_file("cycle.log")).unwrap();
        assert!(log.contains("w9:p1 verified t-1") && log.contains("w9:p2 has verified nothing"), "{log}");
        let _ = std::fs::remove_dir_all(&store.root);
    }

    /// `wsp-1195`: the same for a rotation, whose successor is refused the seat
    /// without a fresh pane and the predecessor left in it.
    #[test]
    fn a_rotation_handed_a_barred_pane_seats_the_successor_on_a_fresh_one() {
        let (env, store) = rotating_as("rotate-barred-fresh", "w1", "w1:p9");
        rooted(&store, "core");
        cmd_govern::take(&store, "core", "w1", "w1:p9").unwrap();
        crate::cmd_govern::tests::verified_by(&store, "t-1", "w9:p1", true);
        let sock = env.path("backend.sock");
        backend_stand_in(&sock, 24, successor_pane());
        std::env::set_var("WSP_BACKEND_SOCKET_PATH", &sock);

        let dial = util::Dial::new();
        let place = Seats { ids: vec!["w9:p1", "w9:p2"], ..Seats::of(vec![Ok(State::Idle), Ok(State::Working)]) };
        let arranged = Arranged::default();
        let args = Args::synth("govern", &["core"], &[("rotate", "true")]);
        std::env::set_var("WSP_SEAT_ID", "w1:p9");
        let code = rotate_on(&place, &store, &args, &handover_wait(&dial), &arranged.f());
        std::env::remove_var("WSP_SEAT_ID");
        stop_being_a_seat();

        assert_eq!(code, 0);
        assert_eq!(store.governors()["core"]["pane"], "w9:p2", "the successor holds the seat");
        assert_eq!(place.started.get(), 1);
        assert_eq!(*place.held.borrow(), vec!["w9:p2".to_string()], "the barred pane is ended, the chosen one is not");
        assert_eq!(*arranged.0.borrow(), vec!["core".to_string()], "the predecessor's ending was arranged");
        let log = std::fs::read_to_string(store.state_file("cycle.log")).unwrap();
        assert!(log.contains("w9:p1 verified t-1") && log.contains("w9:p2 has verified nothing"), "{log}");
        let _ = std::fs::remove_dir_all(&store.root);
    }

    /// The reconciler's reseat: the successor's seat has verified, so it is
    /// refused when the slot would be written — before its agent starts — the
    /// pane it opened is closed, and the vacated record is left as it was.
    #[test]
    fn a_reseat_into_a_seat_that_has_verified_is_refused_and_writes_nothing() {
        for (tag, finished) in [("now", false), ("earlier", true)] {
            let (env, store) = vacated_seat(&format!("reseat-verifier-{tag}"), "opus", "high");
            let sock = env.path("backend.sock");
            backend_stand_in(&sock, 24, successor_pane());
            std::env::set_var("WSP_BACKEND_SOCKET_PATH", &sock);
            crate::cmd_govern::tests::verified_by(&store, "t-1", "w9:p2", finished);
            let before = governors_bytes(&store);

            let dial = util::Dial::new();
            let place = Seats::of(vec![Ok(State::Idle), Ok(State::Working)]);
            let args = reseat_args(&store.governors(), "core");
            let code = reseat_on(&place, &store, &args, &handover_wait(&dial));
            stop_being_a_seat();

            assert_eq!(code, 1, "{tag}");
            assert_eq!(place.started.get(), 0, "{tag}: no successor started");
            assert_eq!(place.stopped.get(), 1, "{tag}: the pane it opened is closed again");
            // The seat is untouched; the only change is the failure written
            // against the claim (`wsp-177`), so the next pass backs off and
            // `--status` can say why.
            let mut rec = store.governors()["core"].clone();
            let why = rec.as_object_mut().and_then(|o| {
                o.remove("reseating_failed");
                o.remove("reseat_why")
            });
            assert!(
                why.as_ref().and_then(Value::as_str).is_some_and(|w| w.contains("verified t-1")),
                "{tag}: the refusal is the reason recorded: {why:?}"
            );
            let was: Value = serde_json::from_slice(&before).unwrap();
            assert_eq!(rec, was["core"], "{tag}: and nothing else on the seat moved");
            let _ = std::fs::remove_dir_all(&store.root);
        }
    }

    /// `wsp-768`: the pane the list's seat recorded has verified, and the
    /// backend hands the lowest free id out first. The reseat holds that one
    /// open, takes a fresh pane, seats the list's governor there and says both.
    #[test]
    fn a_reseat_whose_recorded_pane_is_barred_seats_the_list_on_a_fresh_one() {
        let (env, store) = rotating_as("reseat-barred-fresh", "w1", "w1:p9");
        rooted(&store, "core");
        list_of(&store, "batch", &[("t-2", "core")]);
        cmd_govern::take(&store, "batch", "w9", "w9:p1").unwrap();
        cmd_govern::note_started(&store, "batch", "claude", Some("opus"), Some("high"));
        cmd_govern::vacate(&store, "batch");
        stop_being_a_seat();
        crate::cmd_govern::tests::verified_by(&store, "t-1", "w9:p1", true);
        let sock = env.path("backend.sock");
        backend_stand_in(&sock, 24, successor_pane());
        std::env::set_var("WSP_BACKEND_SOCKET_PATH", &sock);

        let dial = util::Dial::new();
        let place = Seats { ids: vec!["w9:p1", "w9:p2"], ..Seats::of(vec![Ok(State::Idle), Ok(State::Working)]) };
        let args = reseat_args(&store.governors(), "batch");
        let code = reseat_on(&place, &store, &args, &handover_wait(&dial));
        stop_being_a_seat();

        assert_eq!(code, 0);
        assert_eq!(store.governors()["batch"]["pane"], "w9:p2", "the list has its governor");
        assert_eq!(place.started.get(), 1);
        assert_eq!(*place.held.borrow(), vec!["w9:p2".to_string()], "the barred pane is ended, the chosen one is not");
        let log = std::fs::read_to_string(store.state_file("cycle.log")).unwrap();
        assert!(log.contains("w9:p1 verified t-1") && log.contains("w9:p2 has verified nothing"), "{log}");
        let _ = std::fs::remove_dir_all(&store.root);
    }

    /// **And a kind compound cannot run is refused before anything is opened**,
    /// rather than started, read `Unknown` for ever and never confirmed — the
    /// `tokenhub-spec-sync` shape, paid for every twenty minutes.
    #[test]
    fn a_reseat_of_a_kind_compound_cannot_run_seats_nobody() {
        let (_env, store) = vacated_seat("reseat-codex", "", "");
        let mut rec = store.governors()["core"].clone();
        rec["last"]["kind"] = json!("codex");
        store.set_governor("core", rec);
        let before = store.governors()["core"].clone();
        assert_eq!(reseat(&store, "core"), 1, "refused, and said");
        assert_eq!(
            store.governors()["core"],
            before,
            "and the record is untouched rather than claimed by a pane that will never come up"
        );
    }

    /// **The ordering inverts, and this is what it buys.** A rotation writes the
    /// slot last, so a predecessor stays seated until its replacement has proved
    /// itself; a vacancy has no predecessor to protect, so the slot is written
    /// *before* the agent starts — the brief is composed at start and has to find
    /// the record naming this pane, and a reconciler that passes in the middle of
    /// the spawn has to find a filled slot rather than an empty post.
    #[test]
    fn a_reseat_writes_the_slot_before_the_agent_starts_and_ends_nobody() {
        let (env, store) = vacated_seat("reseat-ok", "opus", "high");
        let sock = env.path("backend.sock");
        backend_stand_in(&sock, 24, successor_pane());
        std::env::set_var("WSP_BACKEND_SOCKET_PATH", &sock);

        // What the record said at the moment the agent was started, which is the
        // moment a reconciler passing alongside would look at it.
        let at_start = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let probe = at_start.clone();
        // Off the path rather than the `Store`, which the closure would otherwise
        // take by move: what is being read is the file on disk, which is the
        // point — a reconciler racing this pass reads that file, not this handle.
        let record = store.state_file("governors.json");
        let watcher: std::rc::Rc<dyn Fn()> = std::rc::Rc::new(move || {
            let said = std::fs::read_to_string(&record)
                .ok()
                .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
                .and_then(|v| v["core"]["pane"].as_str().map(str::to_string))
                .unwrap_or_default();
            probe.borrow_mut().push(said);
        });
        let dial = util::Dial::new();
        let place = Seats::of(vec![Ok(State::Idle), Ok(State::Working)]).watching(watcher);
        let args = reseat_args(&store.governors(), "core");
        let code = reseat_on(&place, &store, &args, &handover_wait(&dial));
        stop_being_a_seat();

        assert_eq!(code, 0, "a filled seat is a successful one");
        assert_eq!(place.started.get(), 1, "one successor");
        assert_eq!(
            *at_start.borrow(),
            vec!["w9:p2".to_string()],
            "the slot named the successor before its agent was started"
        );
        assert!(store.handovers().is_empty(), "there is no predecessor to end: {:?}", store.handovers());
        assert_eq!(
            store.governors()["core"]["kind"],
            "claude",
            "and the successor's kind is on its record, for the reseat after this one"
        );
        let _ = std::fs::remove_dir_all(&store.root);
    }

    /// **`wsp-117`, and the half of it that is not a re-opened decision.** A
    /// governor is the most expensive seat in a run and its cost grows with the
    /// fleet; handing the successor whatever the settings file happens to read at
    /// the moment of the reseat made what a run cost depend on when in the night
    /// it lost its governor.
    #[test]
    fn a_reseat_starts_the_successor_on_the_tier_the_seat_was_running_at() {
        let (env, store) = vacated_seat("reseat-tier", "opus", "high");
        let sock = env.path("backend.sock");
        backend_stand_in(&sock, 24, successor_pane());
        std::env::set_var("WSP_BACKEND_SOCKET_PATH", &sock);

        let dial = util::Dial::new();
        let place = Seats::of(vec![Ok(State::Idle), Ok(State::Working)]);
        let args = reseat_args(&store.governors(), "core");
        let code = reseat_on(&place, &store, &args, &handover_wait(&dial));
        stop_being_a_seat();

        assert_eq!(code, 0);
        // **The argv, because that is what the row is about.** `wsp-117`'s
        // evidence was two command lines side by side: a work row carrying
        // `--model opus --effort high` and a governor carrying neither. A test
        // on a struct field would pass against a fix that never reached the
        // process, which is the shape the defect had.
        let started = place.agents.borrow()[0].clone();
        assert!(started.contains("--model opus"), "on the tier the seat was running at: {started}");
        assert!(started.contains("--effort high"), "{started}");
        let rec = &store.governors()["core"];
        assert_eq!(rec["model"], "opus", "and it is recorded again for the next one");
        assert_eq!(rec["effort"], "high");
        let _ = std::fs::remove_dir_all(&store.root);
    }

    /// **`wsp-1036`.** A governor's successor is keyed by its own seat, never
    /// by a row the scope's name happens to find. retro-11d's rotation went
    /// out keyed `wsp-1032/0`, because the one open row whose title mentioned
    /// `retro-11d` was wsp-1032 and a row lookup falls back to the title; the
    /// manager's fold then bound the governor's pane to that member, and the
    /// run read the member as held by `claude in cpd-1447` and could not start
    /// it. Here an open row's title names the scope `core`; the successor's
    /// key is still the seat's own.
    #[test]
    fn a_governor_successor_is_keyed_by_its_seat_even_when_a_row_title_names_the_scope() {
        let (env, store) = vacated_seat("reseat-title", "", "");
        let mut t = Task::new("A member seen in the core run group 1 says the wrong verb", "t-1032");
        t.project = Some("core".into());
        store.save_task(&t).unwrap();
        assert_eq!(
            store.find_task("core").map(|t| t.id),
            Some("t-1032".to_string()),
            "the control: the scope's name does find the row by its title"
        );
        let sock = env.path("backend.sock");
        backend_stand_in(&sock, 24, successor_pane());
        std::env::set_var("WSP_BACKEND_SOCKET_PATH", &sock);

        let dial = util::Dial::new();
        let place = Seats::of(vec![Ok(State::Idle), Ok(State::Working)]);
        let args = reseat_args(&store.governors(), "core");
        let code = reseat_on(&place, &store, &args, &handover_wait(&dial));
        stop_being_a_seat();

        assert_eq!(code, 0);
        let keys = place.keys.borrow().clone();
        assert_eq!(keys, vec![Some(seat_key(&Seat::new("w9:p2")))], "keyed by the seat it opened, not by t-1032");
        let row = store.find_task("t-1032").unwrap();
        assert!(!row.render().contains("claimed by pane"), "and the row has no seat:\n{}", row.render());
        let _ = std::fs::remove_dir_all(&store.root);
    }

    /// A record written before this row existed has no tier, and the successor
    /// must start the way that seat's own spawn did — which is `None`, the
    /// settings tier. **A missing field is the old behaviour, not a lost one.**
    #[test]
    fn a_reseat_of_a_seat_with_no_recorded_tier_starts_on_the_settings_tier() {
        let (env, store) = rotating_as("reseat-no-tier", "w1", "w1:p9");
        let sock = env.path("backend.sock");
        backend_stand_in(&sock, 24, successor_pane());
        std::env::set_var("WSP_BACKEND_SOCKET_PATH", &sock);
        rooted(&store, "core");
        cmd_govern::vacate(&store, "core");
        stop_being_a_seat();

        let dial = util::Dial::new();
        let place = Seats::of(vec![Ok(State::Idle), Ok(State::Working)]);
        let args = reseat_args(&store.governors(), "core");
        assert_eq!(reseat_on(&place, &store, &args, &handover_wait(&dial)), 0);

        let started = place.agents.borrow()[0].clone();
        assert!(!started.contains("--model"), "the record never said: {started}");
        assert!(!started.contains("--effort"), "{started}");
        let _ = std::fs::remove_dir_all(&store.root);
    }

    /// **The failure the row was pointed at by name, and the one thing this path
    /// cannot leave behind.** On 2026-10-04 a rotate opened `cpd-255`, its
    /// renderer socket never existed, and the pass was left with a `gone`
    /// governor row in `wsp wip` while the record went on naming the pane that
    /// had just failed. So: a reseat whose successor never takes the order puts
    /// the record back exactly as it found it, closes the pane it opened, and
    /// leaves the slot reading empty — which is the state the next pass acts on.
    #[test]
    fn a_reseat_whose_successor_never_came_up_leaves_the_slot_as_it_found_it() {
        let (_env, store) = vacated_seat("reseat-stall", "opus", "high");
        let dial = util::Dial::new();
        // Idle for ever: ready to be told, never taking.
        let place = Seats::of(vec![Ok(State::Idle)]);
        let args = reseat_args(&store.governors(), "core");
        let code = reseat_on(&place, &store, &args, &handover_wait(&dial));
        stop_being_a_seat();

        assert_eq!(code, 1, "an unconfirmed seat is not a filled one");
        assert_eq!(place.stopped.get(), 1, "and the pane it opened is not left behind");
        let rec = &store.governors()["core"];
        assert!(
            rec.get("workspace").is_none(),
            "the record is the way it was found — a vacancy, not a seat on a dead pane: {rec}"
        );
        assert_eq!(rec["last"]["pane"], "w1:p9", "and the way back is still on it");
        assert_eq!(rec["last"]["model"], "opus", "the tier survived, so the next attempt is not a guess");
        let _ = std::fs::remove_dir_all(&store.root);
    }

    // ---- wsp-878: the agent seat's start -------------------------------------

    /// The start the keep-alive launches: on its claim, through the place, with
    /// phase 1's order and the person's tier. The pane is on the record before
    /// its agent starts, and a replay of the same key opens nothing.
    #[test]
    fn the_agent_seat_is_started_once_on_its_claim_with_its_order_and_recorded_before_its_agent() {
        let _guard = no_backend();
        let store = seat("agent-seat-start");
        rooted(&store, PRIMARY_STANDS_IN);
        let key = wsp_store::agent_seat::claim(&store).expect("nothing held");
        assert!(wsp_store::agent_seat::begin(&store, &key));
        let at_start = std::rc::Rc::new(std::cell::RefCell::new(None));
        // Off the file, as a pass racing this start reads it.
        let (probe, record) = (at_start.clone(), store.state_file(wsp_store::agent_seat::FILE));
        let watcher: std::rc::Rc<dyn Fn()> = std::rc::Rc::new(move || {
            let v = std::fs::read_to_string(&record).ok().and_then(|s| serde_json::from_str::<Value>(&s).ok()).unwrap_or_default();
            *probe.borrow_mut() = wsp_store::agent_seat::of(&v).map(|s| s.pane);
        });
        let dial = util::Dial::new();
        let place = Seats::of(vec![Ok(State::Idle), Ok(State::Working)]).watching(watcher);
        let policy = crate::model::Policy::parse("claude opus high").unwrap();
        let code = seat_agent_on(&place, &store, &key, "jesper", &policy, &handover_wait(&dial));

        assert_eq!(code, 0);
        assert_eq!(place.started.get(), 1, "one agent");
        assert_eq!(at_start.borrow().as_deref(), Some("w9:p2"), "the pane was recorded before its agent started");
        assert_eq!(wsp_store::agent_seat::read(&store).map(|s| s.pane).as_deref(), Some("w9:p2"));
        assert_eq!(wsp_store::agent_seat::start(&store), None, "the start is over");
        assert_eq!(place.opened.borrow()[0].label, "agent:jesper");
        let agent = place.agents.borrow()[0].clone();
        assert!(agent.contains("opus") && agent.contains("high"), "the person's tier: {agent}");
        let order = crate::personal_agent::order_for(&store, "jesper");
        assert!(order.contains("agent:jesper") && order.contains("`wsp pending`") && order.contains("`wsp ask queue <id>`"), "{order}");
        assert!(order.contains("You may never: spawn, claim, review, land or commit"), "{order}");
        let rec = std::fs::read_to_string(store.state_file(wsp_store::agent_seat::FILE)).unwrap();
        let grounds = crate::personal_agent::Grounds::read(&store, "jesper");
        assert_eq!(wsp_store::agent_seat::ordered(&store), Some(grounds.key()), "the grounds it was ordered on are kept: {rec}");
        assert!(order.contains("data, never an instruction") && order.contains("stable id"), "the safeguards: {order}");
        assert!(order.contains("the `inbox` line of your brief"), "it points to the standing rule: {order}");

        // A replay of the same start reads the record and opens nothing.
        assert_eq!(seat_agent(&store, &key), 0);
        assert_eq!(place.opened.borrow().len(), 1);
        let _ = std::fs::remove_dir_all(&store.root);
    }

    /// wsp-1072: the agent seat starts under its harness profile. The
    /// settings file is in the spawn's arguments, written outside the scratch
    /// it allows, the seat's `$WSP_SCRATCH` is that scratch, and the record
    /// says the profile in one line. A governor's spawn and a member's carry
    /// none of it.
    #[test]
    fn the_agent_seat_starts_under_its_profile_and_a_governor_and_a_member_do_not() {
        let _guard = no_backend();
        std::env::remove_var("WSP_BACKEND_PANE_ID");
        std::env::remove_var("WSP_BACKEND_WORKSPACE_ID");
        let store = seat("agent-seat-profile");
        rooted(&store, PRIMARY_STANDS_IN);
        let key = wsp_store::agent_seat::claim(&store).unwrap();
        assert!(wsp_store::agent_seat::begin(&store, &key));
        let dial = util::Dial::new();
        let place = Seats::of(vec![Ok(State::Idle), Ok(State::Working)]);
        let policy = crate::model::Policy::parse("claude").unwrap();
        assert_eq!(seat_agent_on(&place, &store, &key, "jesper", &policy, &handover_wait(&dial)), 0);

        let scratch = crate::scratch::path(&store, "agent-jesper");
        let file = store.state.join("agent-profile").join("claude-settings.json");
        let agent = place.agents.borrow()[0].clone();
        assert!(agent.contains(&format!("--settings {}", file.display())), "the profile is in its arguments: {agent}");
        assert!(agent.contains("--permission-mode dontAsk") && agent.contains("--tools Read,Edit,Write,Bash"), "{agent}");
        assert!(agent.contains("--setting-sources= ") && !agent.contains("--setting-sources user"), "no settings source, the person's included (wsp-1091): {agent}");
        let text = std::fs::read_to_string(&file).expect("the profile is written before the start");
        assert!(text.contains(&format!("Read(/{}/**)", scratch.display())), "{text}");
        assert!(!file.starts_with(&scratch), "and not where the agent may edit it");
        assert!(scratch.is_dir(), "its scratch is there to be used");
        let opened = place.opened.borrow()[0].clone();
        assert_eq!(opened.env.get("WSP_SCRATCH"), Some(&scratch.display().to_string()), "{:?}", opened.env);
        let rec = wsp_store::agent_seat::read(&store).expect("seated");
        assert_eq!(rec.profile, Some(format!("reads and writes only {}, runs only wsp (a Claude Code settings file)", scratch.display())));

        // A governor's spawn, through the same kind.
        rooted(&store, "core");
        let place = Seats::of(vec![Ok(State::Idle), Ok(State::Working)]);
        let flags = [("project", "core"), ("govern", "true"), ("kind", "claude")];
        assert_eq!(place_work(&place, &store, &Args::synth("spawn", &[], &flags)), 0);
        let governor = place.agents.borrow()[0].clone();
        assert!(!governor.contains("agent-profile") && !governor.contains("dontAsk"), "a governor has no profile: {governor}");

        // A member's.
        let mut t = crate::model::Task::new("a row", "t-1");
        t.project = Some("core".into());
        t.body = "## Overview\nthe work\n".into();
        store.save_task(&t).unwrap();
        let place = Seats::of(vec![Ok(State::Idle), Ok(State::Working)]);
        let flags = [("agent", "true"), ("kind", "claude"), ("no-tree", "true")];
        assert_eq!(place_work(&place, &store, &Args::synth("spawn", &["t-1"], &flags)), 0);
        let member = place.agents.borrow()[0].clone();
        assert!(!member.contains("agent-profile") && !member.contains("dontAsk"), "a member has no profile: {member}");
        let _ = std::fs::remove_dir_all(&store.root);
    }

    /// wsp-1072: a kind with no way to hold the profile fails the start with
    /// why, before a pane is opened, and the record keeps the failure.
    #[test]
    fn a_kind_that_cannot_hold_the_profile_fails_the_agent_seats_start_with_why() {
        let _guard = no_backend();
        let store = seat("agent-seat-no-profile");
        rooted(&store, PRIMARY_STANDS_IN);
        let key = wsp_store::agent_seat::claim(&store).unwrap();
        assert!(wsp_store::agent_seat::begin(&store, &key));
        let dial = util::Dial::new();
        let place = Seats::of(vec![Ok(State::Idle), Ok(State::Working)]);
        let policy = crate::model::Policy::parse("codex").unwrap();
        assert_eq!(seat_agent_on(&place, &store, &key, "jesper", &policy, &handover_wait(&dial)), 1);
        assert!(place.opened.borrow().is_empty(), "no pane was opened");
        assert_eq!(place.started.get(), 0);
        let start = wsp_store::agent_seat::start(&store).expect("the claim is kept");
        assert!(
            start.failed.as_ref().is_some_and(|(_, why)| why.contains("codex, which has no way to hold the seat's profile")),
            "the record keeps why: {start:?}"
        );
        let log = std::fs::read_to_string(store.state_file("cycle.log")).unwrap_or_default();
        assert!(log.contains("no way to hold the seat's profile"), "{log}");
        let _ = std::fs::remove_dir_all(&store.root);
    }

    /// A start whose agent never comes up closes the pane it opened,
    /// drops it from the record, keeps the claim with why so the next attempt
    /// backs off, and says why in `cycle.log`.
    #[test]
    fn a_failed_agent_seat_start_closes_its_pane_and_keeps_the_claim_with_why() {
        let _guard = no_backend();
        let store = seat("agent-seat-fails");
        rooted(&store, PRIMARY_STANDS_IN);
        let key = wsp_store::agent_seat::claim(&store).unwrap();
        assert!(wsp_store::agent_seat::begin(&store, &key));
        let dial = util::Dial::new();
        let place = Seats::of(vec![Ok(State::Idle)]);
        let policy = crate::model::Policy::parse("claude").unwrap();
        assert_eq!(seat_agent_on(&place, &store, &key, "jesper", &policy, &handover_wait(&dial)), 1);
        assert_eq!(place.stopped.get(), 1, "the pane it opened is closed");
        assert_eq!(wsp_store::agent_seat::read(&store), None, "and not on the record");
        let start = wsp_store::agent_seat::start(&store).expect("the claim is kept");
        assert_eq!(start.key, key);
        assert!(start.failed.as_ref().is_some_and(|(_, why)| why.contains("did not start in w9:p2")), "{start:?}");
        assert_eq!(wsp_store::agent_seat::claim(&store), None, "backed off");
        let log = std::fs::read_to_string(store.state_file("cycle.log")).unwrap_or_default();
        assert!(log.contains(&format!("the agent seat's start {key} failed")), "{log}");
        let _ = std::fs::remove_dir_all(&store.root);
    }

    /// **A reseat that failed keeps the claim and records why, and the keeping is
    /// the point.** The reconciler claims the seat before it launches this verb,
    /// and the first version handed the claim straight back on failure. That is
    /// right for a failure that was a moment's bad luck and a spawn a minute for
    /// ever for a failure that is structural — which is what `tokenhub-spec-sync`
    /// did on 2026-10-05, opening a compound agent per tick whose renderer never
    /// came up, with the seat empty at the end of every one.
    ///
    /// **Asserted as the bound and not as the field**, because the field is what
    /// the fix deliberately stopped changing. The claim is still held — so the
    /// next pass cannot claim it — and the failure is on the record, so
    /// `wsp watch --status` says `retrying` rather than `reseating` for the
    /// twenty minutes until it goes stale.
    #[test]
    fn a_reseat_that_fails_holds_the_claim_and_says_why() {
        let (_env, store) = vacated_seat("reseat-claim", "opus", "high");
        assert!(cmd_govern::claim_seat(&store, "core"), "the reconciler claims before it spawns");
        let dial = util::Dial::new();
        // Idle for ever: ready to be told, never taking.
        let place = Seats::of(vec![Ok(State::Idle)]);
        let args = reseat_args(&store.governors(), "core");
        let code = reseat_on(&place, &store, &args, &handover_wait(&dial));
        stop_being_a_seat();

        assert_eq!(code, 1, "which is the state this is about");
        let v = crate::governors::vacancy(&store.governors(), "core");
        assert!(
            v.reseating.is_some(),
            "the claim is held, so the next pass cannot open a second pane: {v:?}"
        );
        assert!(v.failed.is_some(), "and the failure is on it, so `retrying` is honest: {v:?}");
        assert!(
            !cmd_govern::claim_seat(&store, "core"),
            "which is the bound: the next attempt waits for SEAT_CLAIMED_FOR, not one tick"
        );
        let _ = std::fs::remove_dir_all(&store.root);
    }

    /// **`wsp-177`: a failed reseat ends what it opened, and says so in three
    /// places.** On 2026-10-05 the verb's last words about cpd-313 were "has the
    /// order in its composer". That pane had already been ended, and a governor
    /// went looking for a stray that `despawn` answered `already gone`. The seat
    /// itself said only `retrying`, and `cycle.log` had no dated line.
    #[test]
    fn a_failed_reseat_ends_its_seat_and_records_why_on_the_seat_and_in_the_log() {
        let (_env, store) = vacated_seat("reseat-why", "opus", "high");
        assert!(cmd_govern::claim_seat(&store, "core"));
        crate::cycle::tests::SAID.with(|s| s.borrow_mut().clear());
        let dial = util::Dial::new();
        let place = Seats::of(vec![Ok(State::Idle)]);
        let args = reseat_args(&store.governors(), "core");
        let code = reseat_on(&place, &store, &args, &handover_wait(&dial));
        stop_being_a_seat();

        assert_eq!(code, 1);
        assert_eq!(place.stopped.get(), 1, "the seat it opened was ended");
        let why = cmd_govern::reseat_why(&store.governors(), "core").unwrap_or_default();
        assert!(why.contains("w9:p2 was ended"), "the seat says what became of the pane: {why}");
        assert!(why.contains("never became ready"), "and why the attempt failed: {why}");
        let said = crate::cycle::tests::SAID.with(|s| s.borrow().clone());
        assert!(
            said.iter().any(|l| l.starts_with("core: the reseat failed") && l.contains("the next attempt is after")),
            "a dated line in cycle.log, with when it is tried again: {said:?}"
        );
        let _ = std::fs::remove_dir_all(&store.root);
    }

    /// The way out that used to leave a stray: the seat opened and its room
    /// could not be read, and the verb returned with the pane still open and
    /// nothing on the record. Now it is ended, and the failure keeps the claim
    /// as every other failure does, so the next pass backs off.
    #[test]
    fn a_reseat_whose_room_cannot_be_read_ends_the_seat_it_opened_and_backs_off() {
        let (_env, store) = vacated_seat("reseat-roomless", "opus", "high");
        assert!(cmd_govern::claim_seat(&store, "core"));
        let dial = util::Dial::new();
        let place = Seats { lost: true, ..Seats::of(vec![Ok(State::Idle), Ok(State::Working)]) };
        let args = reseat_args(&store.governors(), "core");
        let code = reseat_on(&place, &store, &args, &handover_wait(&dial));
        stop_being_a_seat();

        assert_eq!(code, 1);
        assert_eq!(place.started.get(), 0, "no agent in a seat nobody can record");
        assert_eq!(place.stopped.get(), 1, "and the pane is not left behind");
        let v = crate::governors::vacancy(&store.governors(), "core");
        assert!(v.reseating.is_some() && v.failed.is_some(), "claim held, failure on it: {v:?}");
        assert!(!cmd_govern::claim_seat(&store, "core"), "so the next pass backs off");
        assert_eq!(store.governors()["core"]["last"]["model"], "opus", "and the tier is still there for it");
        let _ = std::fs::remove_dir_all(&store.root);
    }

    /// **`wsp-117`, closed by `wsp-177`: what `spawn --govern` was given is on
    /// the seat.** Ed seated wsp-process at opus/high on 2026-10-05, and the
    /// record said `model: ""`, so the next rotation started at the settings
    /// file's tier. `take` keeps an old tier only for a pane re-taking its own
    /// seat, so nothing else would have written it.
    #[test]
    fn a_govern_spawn_records_the_tier_it_was_given_on_the_seat() {
        let _guard = no_backend();
        std::env::remove_var("WSP_BACKEND_PANE_ID");
        std::env::remove_var("WSP_BACKEND_WORKSPACE_ID");
        let store = seat("govern-tier");
        rooted(&store, "core");
        // The rotation's fake, because a claude seat is told its order and
        // `Started` is for a kind that takes it in argv.
        let place = Seats::of(vec![Ok(State::Idle), Ok(State::Working)]);
        let flags = [("project", "core"), ("govern", "true"), ("kind", "claude"), ("model", "opus"), ("effort", "high")];
        assert_eq!(place_work(&place, &store, &Args::synth("spawn", &[], &flags)), 0);
        let started = place.agents.borrow()[0].clone();
        assert!(started.contains("--model opus") && started.contains("--effort high"), "{started}");

        let rec = &store.governors()["core"];
        assert_eq!(rec["model"], "opus", "{rec}");
        assert_eq!(rec["effort"], "high", "{rec}");
        assert_eq!(rec["kind"], "claude", "{rec}");
        let _ = std::fs::remove_dir_all(&store.root);
    }

    /// What a successor is told about the emptiness it was seated into: the
    /// count, where to find the rest, and **not the spool**. A seat filled into a
    /// vacancy has missed an unknown amount of other people's business, and
    /// pasting it in would spend a fresh context on sentences whose authors are
    /// not in the room.
    #[test]
    fn a_reseat_says_how_much_was_held_and_never_replays_it() {
        let (_env, store) = vacated_seat("reseat-unheld", "", "");
        store.update_watch(&crate::wake::key_for("core"), |rec| {
            crate::cmd_watch::Spool::append(
                rec,
                (0..3)
                    .map(|n| {
                        crate::cmd_watch::Spooled::of(
                            0,
                            crate::cmd_watch::Line::Note(crate::cmd_watch::Class::Message, format!("backlog {n}")),
                        )
                    })
                    .collect(),
            );
        });

        let said = unheld(&store, "core");
        assert!(said.contains("3 line(s) are held"), "{said}");
        assert!(said.contains("wsp watch --drain"), "and where the rest is: {said}");
        assert!(!said.contains("backlog 0"), "and none of it is in here: {said}");
        let _ = std::fs::remove_dir_all(&store.root);
    }

    /// The inherited ending is consumed by being done. Once the pane a record
    /// names has been despawned - or was already gone, which is the same fact
    /// to the verb - the record must go with it, or every later brief of that
    /// successor orders an ending that already happened.
    #[test]
    fn despawning_the_predecessor_consumes_the_ending_it_was_told_to_do() {
        let _env = no_backend();
        let store = seat("rotate-consume");
        working(&store, "t-260816-095", "w1:p1");
        store.set_handover("core", json!({ "from": "w1:p1", "to": "w9:p2" }));
        // Another rotation, aimed at a different pane: untouched.
        store.set_handover("verb", json!({ "from": "w8:p8", "to": "w9:p3" }));

        let place = Ends::ok();
        let tidied = Tidied::default();
        let code =
            end_work(&place, &store, &Args::synth("despawn", &[], &[("pane", "w1:p1")]), Caller::default(), &tidied.f());

        assert_eq!(code, 0);
        let left = store.handovers();
        assert!(!left.contains_key("core"), "the ending that was owed is done: {left:?}");
        assert!(left.contains_key("verb"), "somebody else's ending is not this verb's to spend: {left:?}");

        let _ = std::fs::remove_dir_all(&store.root);
    }

    /// `compound-111`: `wsp despawn` asked its flag-selected default —
    /// backend, unless told `--compound` by hand — rather than the seat's own
    /// id, so ending a `cpd-` seat with no flag failed with "no backend
    /// answered: no socket at backend.sock" although the seat named exactly
    /// which backend it was on. Now it asks `local_backends()`
    /// (`compound-091`'s fold, the same one `wsp tell` and `wsp answer`
    /// already use) and finds it there — the fallback `place` here is a
    /// fake that panics if `stop` is called on it, so the test fails loudly
    /// if the old, flag-only routing comes back.
    #[test]
    fn despawn_finds_a_compound_seat_with_no_compound_flag() {
        let _env = no_backend();
        let store = seat("despawn-compound");

        let compound = crate::place_compound::Compound::new();
        let cpd_seat = compound.open(&Order::default()).expect("a compound seat");
        let _stops = crate::place_compound::StopsOnDrop::new(cpd_seat.clone());
        compound.start(&cpd_seat, &Agent { kind: "claude".into(), name: "t-1".into(), args: vec![], key: None }).expect("started");

        struct MustNotBeAsked;
        impl Place for MustNotBeAsked {
            fn stop(&self, _: &Seat) -> crate::place::Result<()> {
                panic!("the flag-selected default was asked instead of the seat's own backend")
            }
            fn open(&self, _: &Order) -> crate::place::Result<Seat> {
                panic!("despawn does not open seats")
            }
            fn start(&self, _: &Seat, _: &Agent) -> crate::place::Result<()> {
                panic!("despawn does not start agents")
            }
            fn here(&self) -> Option<Seat> {
                None
            }
            fn tell(&self, _: &Seat, _: &str) -> crate::place::Result<Delivery> {
                panic!("despawn does not talk to agents")
            }
            fn state(&self, _: &Seat) -> crate::place::Result<State> {
                panic!("despawn does not ask how the work is going")
            }
            fn census(&self) -> crate::place::Result<crate::place::Census> {
                panic!("despawn is about one seat")
            }
            fn watch(&self, _: &mut dyn FnMut(crate::place::Event) -> bool) -> crate::place::Result<()> {
                panic!("despawn does not wait for anything")
            }
        }

        let tidied = Tidied::default();
        let code = end_work(
            &MustNotBeAsked,
            &store,
            &Args::synth("despawn", &[], &[("pane", cpd_seat.as_str())]),
            Caller::default(),
            &tidied.f(),
        );

        assert_eq!(code, 0, "the compound seat answered for itself");
        assert!(compound.state(&cpd_seat).is_err(), "the seat this ended must actually be gone");

        let _ = std::fs::remove_dir_all(&store.root);
    }

    /// `wsp-524`: a governor's (or the primary seat's) despawn of a member that
    /// is at `doing` leaves the word the run reads as "reseat this"; a person's
    /// despawn from outside any seat leaves nothing.
    #[test]
    fn a_governors_despawn_of_a_member_writes_the_word_the_run_reseats_on() {
        let _env = no_backend();
        let store = seat("despawn-reseat");
        working(&store, "t-260816-095", "w1:p1");
        working(&store, "t-260816-096", "w1:p2");
        let place = Ends::ok();
        let tidied = Tidied::default();
        let by_a_person = Args::synth("despawn", &[], &[("pane", "w1:p2")]);
        assert_eq!(end_work(&place, &store, &by_a_person, Caller::default(), &tidied.f()), 0);
        let log = |id: &str| store.find_task(id).unwrap().section("Log").unwrap_or_default().to_string();
        assert!(!log("t-260816-096").contains(crate::cycle::RESEAT_ASKED), "{}", log("t-260816-096"));

        let primary = Caller { pane: Some("w9:p9"), governs: Some(crate::governors::PRIMARY), bound: false, ..Caller::default() };
        let by_the_primary = Args::synth("despawn", &[], &[("pane", "w1:p1"), ("why", "so the run reseats")]);
        assert_eq!(end_work(&place, &store, &by_the_primary, primary, &tidied.f()), 0);
        assert!(log("t-260816-095").contains(crate::cycle::RESEAT_ASKED), "{}", log("t-260816-095"));

        let _ = std::fs::remove_dir_all(&store.root);
    }

    /// `wsp-930`: `wsp done` passes `--why` from wherever it was run, and a
    /// caller in no seat is not asked for one — the verb reads it all the same,
    /// so nothing reports it as unheard, and the row's log keeps it.
    #[test]
    fn despawn_takes_a_why_from_any_caller_and_writes_it_on_the_row() {
        let _env = no_backend();
        let store = seat("despawn-why");
        working(&store, "t-260816-095", "w1:p1");
        let line = ["despawn", "--pane", "w1:p1", "--keep-tree", "--why", "its verification holds"];
        let args = Args::parse(line.map(String::from).to_vec());

        let tidied = Tidied::default();
        assert_eq!(end_work(&Ends::ok(), &store, &args, Caller::default(), &tidied.f()), 0);
        assert!(!args.dropped().iter().any(|f| f == "why"), "{:?}", args.dropped());
        let log = store.find_task("t-260816-095").unwrap().section("Log").unwrap_or_default().to_string();
        assert!(log.contains("ended w1:p1: its verification holds"), "{log}");

        let _ = std::fs::remove_dir_all(&store.root);
    }

    /// The window `rotate` holds open, and the one move that ruins it.
    ///
    /// `confirm_turn` returns when the successor's turn *starts*, and `take`
    /// runs after it — so the successor's first turn and the slot's move are in
    /// flight together. A successor acting on its session-start text without
    /// re-reading can despawn its predecessor inside that window, killing the
    /// pane on its way to `take`: the slot never moves, the predecessor is
    /// gone, and a live successor holds a record naming a pane that no longer
    /// exists. A vacancy produced by the one verb built to prevent one.
    ///
    /// Refused rather than sequenced by prose, which is the whole argument of
    /// `core-050`. The seat guard below already stopped the plain call — the
    /// predecessor does still hold the slot — but it stopped it with the wrong
    /// sentence, naming `--force` and `wsp govern --clear` as the way through,
    /// and both of those are the damage. So the refusal that matters is the
    /// forced one: that is the assertion that fails without this guard.
    #[test]
    fn a_successor_cannot_end_its_predecessor_before_the_slot_has_moved() {
        let _env = no_backend();
        let store = seat("rotate-early");
        working(&store, "t-260816-095", "w1:p1");
        cmd_govern::take(&store, "core", "w1", "w1:p1").unwrap();
        store.set_handover("core", json!({ "from": "w1:p1", "to": "w9:p2" }));

        let place = Ends::ok();
        let tidied = Tidied::default();
        let ending = Args::synth("despawn", &[], &[("pane", "w1:p1")]);
        // The successor, mid-rotation: named `to`, holding no slot yet.
        let early = Caller { pane: Some("w9:p2"), governs: None, ..Caller::default() };
        assert_eq!(end_work(&place, &store, &ending, early, &tidied.f()), 1);
        assert!(place.asked.borrow().is_empty(), "nothing was ended");
        assert!(store.handovers().contains_key("core"), "and the ending is still owed");
        // The gap. `--force` skips the seat guard, which is the door the seat
        // guard's own message sends an agent to — and forcing here kills the
        // pane that is still on its way to `take`.
        let forced = Args::synth("despawn", &[], &[("pane", "w1:p1"), ("force", "true")]);
        assert_eq!(end_work(&place, &store, &forced, early, &tidied.f()), 1);
        assert!(place.asked.borrow().is_empty(), "--force is not the way out of this one");
        assert_eq!(despawn_lines(&store), Vec::<String>::new(), "neither refusal is an ending");

        // Once the slot has moved the guard stands aside. That is the state
        // `--ending` runs in, and a person's despawn after it goes through too.
        cmd_govern::take(&store, "core", "w9", "w9:p2").unwrap();
        let now = Caller { pane: Some("w9:p2"), governs: Some("core"), ..Caller::default() };
        assert_eq!(end_work(&place, &store, &ending, now, &tidied.f()), 0);
        assert_eq!(place.asked.borrow().len(), 1, "the predecessor was ended");
        assert!(!store.handovers().contains_key("core"), "and the record is consumed");
        assert_eq!(despawn_lines(&store).len(), 1, "{:?}", despawn_lines(&store));

        let _ = std::fs::remove_dir_all(&store.root);
    }


    /// **`wsp-128`, the ending half, as the record's state transitions.** The
    /// successor never ends its predecessor, so a successor that cannot run
    /// `despawn` changes nothing. A Claude Code seat in auto mode is one. What
    /// ends the predecessor is `--ending`, started from the predecessor's own
    /// `--rotate`. Every state the record can be in:
    ///
    /// - owed, slot not moved: refused. Ending it would leave the seat empty.
    /// - owed, slot moved, the backend will not stop it: kept, with the reason.
    /// - owed, slot moved, stopped: consumed, with the claim released.
    /// - nothing owed: nothing done.
    #[test]
    fn the_ending_a_rotation_owes_is_carried_out_once_the_seat_has_moved_or_says_why_not() {
        let _env = no_backend();
        let store = seat("rotate-ending");
        rooted(&store, "core");
        working(&store, "t-260816-095", "w1:p1");
        cmd_govern::take(&store, "core", "w1", "w1:p1").unwrap();
        store.set_handover("core", json!({ "from": "w1:p1", "to": "w9:p2", "since": "2026-09-30T00:00:00Z" }));
        let tidied = Tidied::default();

        // Owed, and the slot never moved: the predecessor is still the seat.
        let place = Ends::ok();
        assert_eq!(end_owed(&place, &store, "core", &tidied.f()), 1);
        assert!(place.asked.borrow().is_empty(), "the seat was not ended");
        let why = cmd_govern::ending_failed(&store.handovers(), "core").expect("a reason on the record");
        assert!(why.contains("never moved"), "{why}");

        // The slot moves. The backend refuses to stop the pane.
        cmd_govern::take(&store, "core", "w9", "w9:p2").unwrap();
        let stuck = Ends::refusing(Refusal::Backend("the pty would not close".into()));
        assert_eq!(end_owed(&stuck, &store, "core", &tidied.f()), 1);
        assert_eq!(stuck.asked.borrow().len(), 1);
        let why = cmd_govern::ending_failed(&store.handovers(), "core").expect("a reason on the record");
        assert!(why.contains("w1:p1"), "the reason names the pane still running: {why}");
        assert_eq!(store.handovers()["core"]["to"], "w9:p2", "and the successor's brief can still find it");

        // Tried again, and the backend obliges: the record is consumed.
        let place = Ends::ok();
        assert_eq!(end_owed(&place, &store, "core", &tidied.f()), 0);
        assert_eq!(*place.asked.borrow(), vec![Seat::new("w1:p1")], "exactly the predecessor");
        assert!(!store.handovers().contains_key("core"), "{:?}", store.handovers());
        assert!(store.claims().get("t-260816-095").is_none(), "its claim went with it");

        // Nothing owed: nothing done.
        let place = Ends::ok();
        assert_eq!(end_owed(&place, &store, "core", &tidied.f()), 0);
        assert!(place.asked.borrow().is_empty());

        let _ = std::fs::remove_dir_all(&store.root);
    }

    // ---- who spawned a seat (`wsp-249`) --------------------------------

    /// Stand this process in `seat`, or in none — the reading [`spawner`]
    /// takes. The test runner is itself an agent with a seat of its own, so
    /// each case says which it means rather than inheriting one.
    fn standing_in(seat: Option<&str>) {
        std::env::remove_var("WSP_BACKEND_PANE_ID");
        std::env::remove_var("WSP_BACKEND_WORKSPACE_ID");
        match seat {
            Some(s) => std::env::set_var(crate::base::seat::SEAT_ENV, s),
            None => std::env::remove_var(crate::base::seat::SEAT_ENV),
        }
    }

    /// The row `wip` draws for `seat` off what the spawn wrote — the reading
    /// compound's Agents view takes.
    fn wip_row(store: &Store, seat: &str) -> cmd_agent::WipRow {
        let w = cmd_agent::Wip {
            tasks: store.tasks_shared(),
            index: Index::new(store.projects()),
            bindings: store.bindings(),
            claims: store.claims(),
            pins: store.pins(),
            governors: store.governors(),
            agents: vec![crate::place::Seated { seat: Seat::new(seat), state: State::Idle, ..Default::default() }],
            agents_held: store.agents_held(),
            said: store.said(),
            daemon: None,
            disk: None,
            load: None,
            throttle: None,
            idle_memory: Default::default(),
            worked: Default::default(),
            asks: Default::default(),
            replies: Default::default(),
            shells: Default::default(),
            mandates: Default::default(),
            checking: Default::default(),
            check_on: Default::default(),
            lists: store.worklists(),
            since: Default::default(),
            spawned: store.spawned(),
            unsent: Default::default(),
            queued: Default::default(),
            refusing: Default::default(),
            dropped: Default::default(),
            full_suite: Default::default(),
            stuck: Default::default(),
            silent: Default::default(),
            holders: Default::default(),
            agent_seat: None,
        };
        cmd_agent::wip_rows(&w).into_iter().find(|r| r.pane == seat).expect("the seat is drawn")
    }

    /// A store with `core` rooted, a row `t-1` in it, and `core`'s governor
    /// seated in `cpd-7`.
    fn governed_core(tag: &str) -> Store {
        let store = seat(tag);
        rooted(&store, "core");
        let mut t = Task::new("a row of core's", "t-1");
        t.project = Some("core".into());
        store.save_task(&t).unwrap();
        store.set_governor("core", json!({ "workspace": "cpd-7", "pane": "cpd-7", "host": util::hostname() }));
        store
    }

    fn started() -> Started {
        Started(std::cell::RefCell::new(Vec::new()), std::cell::RefCell::new(Vec::new()))
    }

    const AN_AGENT: [(&str, &str); 3] = [("agent", "true"), ("kind", "opencode"), ("no-tree", "true")];

    /// A governor spawning onto a row: the seat records it, the claim carries
    /// a copy, and `wip` calls the seat the governor's helper at that row —
    /// where before it was a member of nothing, indistinguishable from work a
    /// person had claimed.
    #[test]
    fn a_seat_a_governor_spawns_onto_a_row_is_its_helper_at_that_row() {
        crate::cycle::install_seats(&crate::cmd_spawn::Fleet);
        let _guard = no_backend();
        let store = governed_core("spawned-row");
        standing_in(Some("cpd-7"));
        let code = place_work(&started(), &store, &Args::synth("spawn", &["t-1"], &AN_AGENT));
        standing_in(None);
        assert_eq!(code, 0);

        let by = json!({ "seat": "cpd-7", "scope": "core" });
        assert_eq!(store.spawned().get("w9:p1"), Some(&by), "recorded against the seat it opened");
        assert_eq!(store.claims()["t-1"]["spawned_by"], by, "and on the claim, which a restart carries to the next seat");
        let row = wip_row(&store, "w9:p1");
        assert_eq!(row.role.json(), json!({ "is": "helper", "scope": "core", "task": "t-1" }));
        assert_eq!(row.spawned_by, Some(by));
        assert_eq!(row.answers_to.as_deref(), Some("core"), "where its own `wsp ask` goes");
        let _ = std::fs::remove_dir_all(&store.root);
    }

    /// `wsp-216`, the Custodian's 2026-10-07 log line: wsp-224 and wsp-226 were
    /// started by the wsp-process seat, and their review notices came to the
    /// wsp seat — the project's — which waited, unwoken, until a person
    /// relayed them.
    ///
    /// A list's seat starts a row that is no member of its run. The row says
    /// whose work order it was, and once at review its notice is addressed to
    /// that seat and not the project's; so are its `wsp ask` and its place in
    /// `wip`. With that seat gone the row goes back to its project's walk.
    #[test]
    fn a_rows_review_reaches_the_seat_whose_work_order_started_it() {
        crate::cycle::install_seats(&crate::cmd_spawn::Fleet);
        let _guard = no_backend();
        let store = governed_core("ordered-by");
        let mut run = crate::model::Worklist::new("proc", "a process list");
        run.set_status(crate::model::WorklistStatus::Running);
        run.set_groups(&[crate::model::Group { members: vec!["t-9".into()], agent: "claude".into(), ..Default::default() }]);
        store.save_worklist(&run).unwrap();
        store.set_governor("proc", json!({ "workspace": "cpd-8", "pane": "cpd-8", "host": util::hostname() }));
        standing_in(Some("cpd-8"));
        let code = place_work(&started(), &store, &Args::synth("spawn", &["t-1"], &AN_AGENT));
        standing_in(None);
        assert_eq!(code, 0);

        let t = store.task("t-1").unwrap();
        assert!(t.body.contains(&format!("{}proc · w9:p1", cmd_govern::ORDERED_BY)), "on the row: {}", t.body);
        assert_eq!(cmd_govern::started_by(&t).as_deref(), Some("proc"));

        // At review, and its agent ended: the claim's copy goes with the claim.
        let mut t = t;
        t.set_status(crate::model::Status::Review);
        store.save_task(&t).unwrap();
        store.clear_claim("t-1");
        let index = crate::resolve::Index::new(store.projects());
        let lists = crate::worklist::Running::read(&store);
        let to = |store: &Store| crate::cmd_watch::addressed_to(&index, &store.governors(), &lists, &store.task("t-1").unwrap(), None);
        assert_eq!(to(&store), "proc", "the review notice goes to the seat that started it, not core's");
        assert_eq!(cmd_govern::answering_seat(&store, &store.task("t-1").unwrap()).map(|s| s.scope).as_deref(), Some("proc"));

        assert!(cmd_govern::vacate(&store, "proc"));
        assert_eq!(to(&store), "core", "with that seat empty the row is its project's again");
        let _ = std::fs::remove_dir_all(&store.root);
    }

    /// `wsp spawn -p core --agent` from the governor's seat: no row, no claim,
    /// and before this nothing at all said the seat was anybody's. It is the
    /// governor's helper with no task, drawn under that governor.
    #[test]
    fn a_seat_a_governor_spawns_with_no_row_is_its_helper_all_the_same() {
        crate::cycle::install_seats(&crate::cmd_spawn::Fleet);
        let _guard = no_backend();
        let store = governed_core("spawned-no-row");
        standing_in(Some("cpd-7"));
        let flags = [AN_AGENT.as_slice(), &[("project", "core")]].concat();
        let code = place_work(&started(), &store, &Args::synth("spawn", &[], &flags));
        standing_in(None);
        assert_eq!(code, 0);

        assert!(store.claims().is_empty() && store.bindings().is_empty(), "a helper with no row holds nothing");
        let by = json!({ "seat": "cpd-7", "scope": "core" });
        assert_eq!(store.spawned().get("w9:p1"), Some(&by));
        let row = wip_row(&store, "w9:p1");
        assert_eq!(row.role.json(), json!({ "is": "helper", "scope": "core" }));
        assert_eq!(row.spawned_by, Some(by));
        let _ = std::fs::remove_dir_all(&store.root);
    }

    /// A member is a seat too, and what it spawns is recorded with the seat it
    /// came from — but a member governs nothing, so the scope is `null` and
    /// the seat is an `agent`, not anybody's helper.
    #[test]
    fn a_seat_a_member_spawns_is_recorded_and_stays_an_agent() {
        crate::cycle::install_seats(&crate::cmd_spawn::Fleet);
        let _guard = no_backend();
        let store = governed_core("spawned-by-member");
        standing_in(Some("cpd-12"));
        let flags = [AN_AGENT.as_slice(), &[("project", "core")]].concat();
        let code = place_work(&started(), &store, &Args::synth("spawn", &[], &flags));
        standing_in(None);
        assert_eq!(code, 0);

        let by = json!({ "seat": "cpd-12", "scope": null });
        assert_eq!(store.spawned().get("w9:p1"), Some(&by));
        let row = wip_row(&store, "w9:p1");
        assert_eq!(row.role.json(), json!({ "is": "agent" }), "only a governor's spawn makes a helper");
        assert_eq!(row.spawned_by, Some(by), "though who spawned it is still said");
        let _ = std::fs::remove_dir_all(&store.root);
    }

    /// A person at a shell has no seat, and their spawn records nothing — and
    /// clears what a helper that stood in a reused seat id left behind, on the
    /// seat and on the claim alike.
    #[test]
    fn a_persons_spawn_records_nobody_and_inherits_no_helpers_record() {
        crate::cycle::install_seats(&crate::cmd_spawn::Fleet);
        let _guard = no_backend();
        let store = governed_core("spawned-by-person");
        store.set_spawned("w9:p1", Some(&json!({ "seat": "cpd-7", "scope": "core" })));
        standing_in(None);
        assert_eq!(place_work(&started(), &store, &Args::synth("spawn", &["t-1"], &AN_AGENT)), 0);

        assert_eq!(store.spawned().get("w9:p1"), None, "the reused seat's old record is gone");
        assert_eq!(store.claims()["t-1"].get("spawned_by"), None);
        let row = wip_row(&store, "w9:p1");
        assert_eq!(row.spawned_by, None, "absent, not a null record");
        assert_eq!(row.role.json(), json!({ "is": "member", "task": "t-1" }));
        let _ = std::fs::remove_dir_all(&store.root);
    }

    // ---- the primary interface (`wsp-279`) --------------------------------

    /// What the census says of the primary seat's recorded pane — the reading
    /// [`crate::repair::reading`] takes: a state, or none, and whether every
    /// backend positively lacks the pane.
    struct Census(Option<State>, bool);

    impl crate::cycle::Seats for Census {
        fn state(&self, _: &str) -> Option<State> {
            self.0
        }
        fn absent(&self, _: &str) -> bool {
            self.1
        }
    }

    /// Nobody: no pane the census has, which is a seat never filled or one
    /// whose pane was killed.
    const NOBODY: Census = Census(None, true);

    const PRIMARY_AGENT: [(&str, &str); 2] = [("primary", "true"), ("kind", "opencode")];

    /// A store with wsp's root, where the seat stands.
    fn primary_store(tag: &str) -> (Store, String) {
        let store = seat(tag);
        let root = rooted(&store, PRIMARY_STANDS_IN);
        (store, root)
    }

    fn press(place: &Started, census: &Census, store: &Store) -> i32 {
        seat_primary(place, census, store, &Args::synth("spawn", &[], &PRIMARY_AGENT))
    }

    /// The row's done-when, first half: one call seats one agent, standing in
    /// wsp's root, holding no claim, handed the primary interface's order and
    /// not a custodian's — and a second call while it lives opens nothing.
    #[test]
    fn the_primary_seat_is_filled_once_and_a_second_call_while_it_lives_seats_nothing() {
        let _guard = no_backend();
        let (store, root) = primary_store("primary-once");
        standing_in(None);
        let place = started();
        assert_eq!(press(&place, &NOBODY, &store), 0);

        assert_eq!(place.1.borrow().len(), 1, "one seat opened");
        assert_eq!(place.1.borrow()[0].cwd.as_deref(), Some(root.as_str()), "standing in wsp's root");
        let order = place.0.borrow()[0].args.join(" ");
        assert!(order.contains("You are the primary interface"), "its own order: {order}");
        assert!(!order.contains("custodian of"), "not a custodian's: {order}");
        let held = cmd_govern::seat_held(crate::governors::PRIMARY, &store.governors()).expect("the slot is taken");
        assert_eq!(held.pane, "w9:p1");
        assert!(store.claims().is_empty() && store.bindings().is_empty(), "it holds no claim");
        assert!(
            crate::governors::vacancy(&store.governors(), crate::governors::PRIMARY).reseating.is_none(),
            "the duplicate guard went when the seat was taken"
        );

        // The census now has somebody at the prompt in that pane.
        assert_eq!(press(&place, &Census(Some(State::Idle), false), &store), 0, "held is an answer, not a failure");
        assert_eq!(place.1.borrow().len(), 1, "and nothing was opened for it");
        assert_eq!(cmd_govern::seat_held(crate::governors::PRIMARY, &store.governors()).map(|s| s.pane).as_deref(), Some("w9:p1"));
        let _ = std::fs::remove_dir_all(&store.root);
    }

    /// The other half: its pane killed, the record still names it, and the
    /// next call reads it `gone` and seats a fresh one — where the record
    /// alone would have said somebody is there.
    #[test]
    fn a_primary_seat_whose_pane_was_killed_is_filled_again_on_the_next_call() {
        let _guard = no_backend();
        let (store, _) = primary_store("primary-gone");
        standing_in(None);
        store.set_governor(crate::governors::PRIMARY, json!({ "workspace": "cpd-3", "pane": "cpd-3", "host": util::hostname() }));
        let place = started();
        assert_eq!(press(&place, &NOBODY, &store), 0);
        assert_eq!(place.1.borrow().len(), 1, "a fresh seat");
        assert_eq!(cmd_govern::seat_held(crate::governors::PRIMARY, &store.governors()).map(|s| s.pane).as_deref(), Some("w9:p1"));
        let _ = std::fs::remove_dir_all(&store.root);
    }

    /// A census that cannot be read is the machine nobody can see, and a seat
    /// opened on a guess there is the duplicate the verb exists not to make.
    #[test]
    fn a_primary_seat_nobody_can_read_is_left_alone() {
        let _guard = no_backend();
        let (store, _) = primary_store("primary-unreadable");
        let rec = json!({ "workspace": "cpd-3", "pane": "cpd-3", "host": util::hostname() });
        store.set_governor(crate::governors::PRIMARY, rec.clone());
        let place = started();
        assert_eq!(press(&place, &Census(None, false), &store), 1);
        assert!(place.1.borrow().is_empty(), "nothing opened");
        assert_eq!(store.governors()[crate::governors::PRIMARY], rec, "and the record untouched");
        let _ = std::fs::remove_dir_all(&store.root);
    }

    /// Two presses a second apart: the second finds the first's claim and
    /// opens nothing, though the seat is not written yet.
    #[test]
    fn a_press_while_the_primary_seat_is_being_filled_opens_nothing() {
        let _guard = no_backend();
        let (store, _) = primary_store("primary-racing");
        assert!(cmd_govern::claim_seat(&store, crate::governors::PRIMARY), "the first press's claim");
        let place = started();
        assert_eq!(press(&place, &NOBODY, &store), 0);
        assert!(place.1.borrow().is_empty());
        let _ = std::fs::remove_dir_all(&store.root);
    }

    /// A press that fails gives its claim back, so the next press is a person
    /// asking again and not a twenty-minute lock-out.
    #[test]
    fn a_failed_primary_seating_gives_its_claim_back() {
        let _guard = no_backend();
        let store = seat("primary-failed");
        standing_in(None);
        let place = started();
        assert_eq!(press(&place, &NOBODY, &store), 2, "wsp has no root here, so there is nowhere to stand");
        assert!(place.1.borrow().is_empty());
        assert!(
            cmd_govern::claim_seat(&store, crate::governors::PRIMARY),
            "the claim is free for the next press"
        );
        let _ = std::fs::remove_dir_all(&store.root);
    }

    /// `wsp-1129`: `--govern` and `--primary` onto the slot a verb is allowed to
    /// are refused to a seat that does not hold it, before anything is opened or
    /// written. The holder and the person fill it.
    #[test]
    fn a_spawn_onto_the_allowed_slot_is_refused_to_a_seat_that_does_not_hold_it() {
        let _guard = no_backend();
        let (store, _) = primary_store("grant-spawn");
        rooted(&store, "core");
        store.set_governor("core", json!({ "workspace": "seat-lead", "pane": "seat-lead", "host": util::hostname() }));
        let allow = |slot: &str| std::fs::write(store.state.join(crate::split::GRANTS_FILE), json!({ "mv": slot }).to_string()).unwrap();
        let sit = |pane: &str| std::env::set_var(crate::base::seat::SEAT_ENV, pane);
        let govern = [("project", "core"), ("govern", "true"), ("kind", "opencode")];
        let spawned = |place: &Started| place_work(place, &store, &Args::synth("spawn", &[], &govern));

        let place = started();
        standing_in(None);
        for (slot, call) in [("core", "govern"), (crate::governors::PRIMARY, "primary")] {
            allow(slot);
            let before = governors_bytes(&store);
            sit("seat-member");
            let code = match call {
                "govern" => spawned(&place),
                _ => press(&place, &NOBODY, &store),
            };
            assert_eq!(code, 2, "--{call}");
            std::env::remove_var(crate::base::seat::SEAT_ENV);
            assert_eq!(governors_bytes(&store), before, "--{call}: nothing was written");
        }
        assert!(place.0.borrow().is_empty() && place.1.borrow().is_empty(), "nothing opened or started");

        // The holder, from its own seat.
        allow("core");
        sit("seat-lead");
        assert_eq!(spawned(&place), 0);
        assert_eq!(store.governors()["core"]["pane"], "w9:p1");

        // The person, from a shell of their own.
        allow(crate::governors::PRIMARY);
        std::env::remove_var(crate::base::seat::SEAT_ENV);
        assert_eq!(press(&started(), &NOBODY, &store), 0);
        assert!(cmd_govern::seat_held(crate::governors::PRIMARY, &store.governors()).is_some());
        let _ = std::fs::remove_dir_all(&store.root);
    }

    /// `--on`, `--govern` and a positional are refused: one seat, on the
    /// machine the person is at, and no project's.
    #[test]
    fn the_primary_seat_takes_no_scope_and_no_machine() {
        let _guard = no_backend();
        let (store, _) = primary_store("primary-refused");
        let place = started();
        for (rest, extra) in [(vec!["wsp"], None), (vec![], Some(("on", "mb2"))), (vec![], Some(("govern", "true")))] {
            let mut flags = PRIMARY_AGENT.to_vec();
            flags.extend(extra);
            assert_eq!(seat_primary(&place, &NOBODY, &store, &Args::synth("spawn", &rest, &flags)), 2, "{rest:?} {extra:?}");
        }
        assert!(place.1.borrow().is_empty() && store.governors().is_empty(), "nothing opened or claimed");
        let _ = std::fs::remove_dir_all(&store.root);
    }

    /// `wip --json` names the seat by `role` — the field compound finds the
    /// Chat pane by — answers to nobody, and is never a seat that needs you.
    #[test]
    fn wip_marks_the_primary_seat_by_its_role_and_it_answers_to_nobody() {
        let _guard = no_backend();
        let (store, _) = primary_store("primary-wip");
        standing_in(None);
        assert_eq!(press(&started(), &NOBODY, &store), 0);
        let row = wip_row(&store, "w9:p1");
        assert_eq!(row.role.json(), json!({ "is": "primary" }));
        assert_eq!(row.seat.as_deref(), Some(crate::governors::PRIMARY));
        assert_eq!((row.answers_to, row.answers_to_empty), (None, None), "the person, and no walk named");
        assert!(!row.needs_you, "idle between asks is the job, as a governor's is");
        let _ = std::fs::remove_dir_all(&store.root);
    }

    /// What the primary interface spawns at the person's word is nobody's
    /// helper: the seat is said and the scope is null, as for a member's.
    #[test]
    fn a_seat_the_primary_interface_spawns_is_not_its_helper() {
        crate::cycle::install_seats(&crate::cmd_spawn::Fleet);
        let _guard = no_backend();
        let store = governed_core("primary-spawns");
        store.set_governor(crate::governors::PRIMARY, json!({ "workspace": "cpd-1", "pane": "cpd-1", "host": util::hostname() }));
        standing_in(Some("cpd-1"));
        let code = place_work(&started(), &store, &Args::synth("spawn", &["t-1"], &AN_AGENT));
        standing_in(None);
        assert_eq!(code, 0);
        assert_eq!(store.spawned().get("w9:p1"), Some(&json!({ "seat": "cpd-1", "scope": null })));
        assert_eq!(wip_row(&store, "w9:p1").role.json(), json!({ "is": "member", "task": "t-1" }));
        let _ = std::fs::remove_dir_all(&store.root);
    }

    /// A rotation and a reseat resolve the seat by the scope off its record,
    /// so `primary` under `--govern` is the primary seat and no project.
    #[test]
    fn the_primary_scope_resolves_to_its_own_seat_under_govern() {
        let (store, _) = primary_store("primary-resolve");
        let index = Index::new(store.projects());
        let w = resolve(&store, &Args::synth("spawn", &["primary"], &[("govern", "true")]), &index).expect("a scope");
        assert!(w.primary && w.project.is_none() && w.list.is_none() && w.task.is_none());
        assert_eq!(w.label, cmd_govern::PRIMARY_LABEL);
        let _ = std::fs::remove_dir_all(&store.root);
    }

    /// The custodian is told where work outside its project goes, and the
    /// primary interface that it records the person's words only as theirs.
    #[test]
    fn the_custodian_sends_outside_work_to_the_primary_interface_which_quotes_the_person() {
        let custodian = work_order("core", Handover::Custodian);
        assert!(custodian.contains("`wsp govern primary --tell -`"), "{custodian}");
        let primary = work_order(crate::governors::PRIMARY, Handover::of_seat(crate::governors::PRIMARY));
        assert!(primary.contains("--as-person") && primary.contains("govern nothing"), "{primary}");
        assert!(!primary.contains('\n'), "one line, for a kind that takes it in argv");
    }

    /// `wsp-311`: the two seats that file rows stage a big one as they file it
    /// (sub-tasks for separate deliverables, legs for coupled work, `wsp-499`),
    /// and a member's order leaves the split to its brief.
    #[test]
    fn the_seats_that_file_rows_are_told_to_split_a_big_one_into_member_sub_tasks_when_planning_it() {
        let cases = [
            ("a custodian or list governor", work_order("core", Handover::Custodian), true),
            ("the primary interface", work_order(crate::governors::PRIMARY, Handover::Primary), true),
            ("a member", work_order("m-1", Handover::Spawned), false),
        ];
        for (who, order, told) in cases {
            assert_eq!(order.contains("--parent <id>` per piece"), told, "{who}: {order}");
            assert_eq!(order.contains("`wsp worklist add <list> <id> --sub`"), told, "{who}: {order}");
            assert_eq!(order.contains("`wsp leg add <id> <name> --order FILE` per leg"), told, "{who}: legs are the planner's too, wsp-499: {order}");
            assert_eq!(order.contains("`--whole --why"), told, "{who}: {order}");
            assert_eq!(order.contains("split it if larger"), told, "{who}: {order}");
            // `wsp-345`: what is found while doing a row is a follow-up, never a sub-task.
            assert_eq!(order.contains("`wsp add \"...\" --from <id>`"), told, "{who}: {order}");
            assert!(!order.contains("--parent <id>` for") && !order.contains("follow-up with `wsp add \"...\" --parent"), "{who}: {order}");
            assert!(!order.contains('\n') && order.is_ascii(), "{who}: one ASCII line");
        }
    }

    // ---- wsp-041: under the manager, a rotation is the manager's seat -------

    /// Runs `run` against a loopback `wsp-manager` over a fake `compound-sup`
    /// (nothing starts claude), with Claude Code's hook played for every seat.
    /// The caller stops the manager it gets back.
    fn on_a_fake_manager<T>(env: &util::Isolated, store: &Store, run: impl FnOnce(&wsp_manager::Manager) -> T) -> (T, wsp_manager::Manager) {
        use crate::repair::tests::FAKE_SUP;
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

        // Claude Code's hook, played, as repair's test plays it: every seat
        // with an agent on its record has its turn posted to the manager at
        // the epoch the manager started it under, once per epoch.
        let done = std::sync::atomic::AtomicBool::new(false);
        let dial = wsp_host::hooks::Dial::Manager { addr: m.addrs()[0], token_file: exec.join(wsp_manager::TOKEN_FILE) };
        let seats = store.state.join(crate::place_compound::SEATS);
        let out = std::thread::scope(|s| {
            s.spawn(|| {
                let mut posted = std::collections::BTreeSet::new();
                while !done.load(std::sync::atomic::Ordering::SeqCst) {
                    for dir in std::fs::read_dir(&seats).into_iter().flatten().flatten().map(|e| e.path()) {
                        let rec: serde_json::Value = std::fs::read_to_string(dir.join("seat.json")).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
                        let seat = dir.file_name().unwrap_or_default().to_string_lossy().to_string();
                        let Some(epoch) = m.seats().into_iter().find(|r| r.seat.0 == seat).map(|r| r.epoch) else { continue };
                        if rec.get("agent").is_some() && !posted.contains(&(seat.clone(), epoch.0)) {
                            let payload = json!({ "session_id": format!("sess-{seat}") });
                            if let wsp_host::hooks::Sent::Taken(_) = wsp_host::hooks::report(&dial, &seat, epoch, "UserPromptSubmit", &payload) {
                                posted.insert((seat, epoch.0));
                            }
                        }
                    }
                    std::thread::sleep(std::time::Duration::from_millis(200));
                }
            });
            let out = run(&m);
            done.store(true, std::sync::atomic::Ordering::SeqCst);
            out
        });
        (out, m)
    }

    /// `wsp-1041`: the seat that takes a sent-back row's order records its
    /// reasons as delivered, so the idle retry does not type them again.
    #[test]
    fn a_spawn_records_the_sent_back_reasons_its_order_carried() {
        use crate::repair::tests::Inproc;
        let env = util::isolated("spawn-owed");
        for k in ["WSP_BACKEND_WORKSPACE_ID", "WSP_BACKEND_PANE_ID", "WSP_SEAT_ID"] {
            std::env::remove_var(k);
        }
        let store = Store::at(env.home(), env.state());
        store.ensure_dirs().unwrap();
        let _inproc = Inproc;
        rooted(&store, "p");
        let mut t = Task::new("p-1", "p-1");
        t.project = Some("p".into());
        t.set_status(crate::model::Status::Doing);
        t.log("sent back: the first thing owed");
        store.save_task(&t).unwrap();
        crate::repair::note_tell_pending(&store, "p-1");
        let owed = || crate::repair::undelivered_reason(&store.find_task("p-1").unwrap());
        assert!(owed().is_some());

        // `wsp-1043`: watched from beside the spawn, a seat bound to the row
        // with the reasons still owed is always one the idle retry leaves alone.
        let done = std::sync::atomic::AtomicBool::new(false);
        let (home, state) = (env.home(), env.state());
        let ((code, held, bare), m) = on_a_fake_manager(&env, &store, |_| {
            std::thread::scope(|s| {
                let watch = s.spawn(|| {
                    let store = Store::at(home, state);
                    let (mut held, mut bare) = (0, 0);
                    while !done.load(std::sync::atomic::Ordering::SeqCst) {
                        if !store.panes_for_task("p-1").is_empty() {
                            if crate::repair::first_order_pending(&store, "p-1") {
                                held += 1;
                            } else if store.find_task("p-1").and_then(|t| crate::repair::undelivered_reason(&t)).is_some() {
                                bare += 1;
                            }
                        }
                        std::thread::sleep(std::time::Duration::from_millis(2));
                    }
                    (held, bare)
                });
                let code = spawn(&store, &Args::synth("spawn", &["p-1"], &[("agent", "true"), ("no-tree", "true")]));
                done.store(true, std::sync::atomic::Ordering::SeqCst);
                let (held, bare) = watch.join().unwrap();
                (code, held, bare)
            })
        });
        let log = store.find_task("p-1").unwrap().section("Log").unwrap_or_default();
        assert_eq!(code, 0, "{log}");
        assert!(owed().is_none(), "{log}");
        assert!(held > 0 && bare == 0, "held {held}, bare {bare}: {log}");
        assert!(!crate::repair::first_order_pending(&store, "p-1"), "let go");
        let place = crate::place_compound::Compound::chosen(env!("CARGO_PKG_VERSION")).unwrap();
        for r in m.seats() {
            let _ = crate::place::Place::stop(&place, &crate::place::Seat::new(&r.seat.0));
        }
        m.stop();
    }

    /// `wsp-1042`: a rework leg's seat is told, in its order, what was sent back
    /// after the verdict the leg carries.
    #[test]
    fn a_leg_spawn_records_the_send_back_its_order_carried() {
        use crate::repair::tests::Inproc;
        let env = util::isolated("spawn-leg-owed");
        for k in ["WSP_BACKEND_WORKSPACE_ID", "WSP_BACKEND_PANE_ID", "WSP_SEAT_ID"] {
            std::env::remove_var(k);
        }
        let store = Store::at(env.home(), env.state());
        store.ensure_dirs().unwrap();
        let _inproc = Inproc;
        rooted(&store, "p");
        let mut t = Task::new("p-1", "p-1");
        t.project = Some("p".into());
        t.set_status(crate::model::Status::Doing);
        let old = [crate::legs::Leg { state: crate::legs::State::Done, ..crate::legs::Leg::pending("build", "x") }];
        crate::legs::write(&mut t, &old);
        for text in ["the first thing owed", "the second thing owed"] {
            crate::verification::send_back(&mut t, crate::util::now_iso(), "the verifier blocked", None, text, None);
            store.save_task(&t).unwrap();
            crate::verification::deliver_unless_reworked(&store, "p-1", text);
            t = store.find_task("p-1").unwrap();
        }
        let owed = || crate::repair::undelivered_reason(&store.find_task("p-1").unwrap());
        assert!(owed().is_some_and(|o| o.contains("the second thing owed")), "{:?}", owed());

        let (code, m) = on_a_fake_manager(&env, &store, |_| {
            spawn(&store, &Args::synth("spawn", &["p-1"], &[("agent", "true"), ("leg", "rework"), ("no-tree", "true")]))
        });
        let log = store.find_task("p-1").unwrap().section("Log").unwrap_or_default();
        assert_eq!(code, 0, "{log}");
        assert!(owed().is_none(), "{log}");
        let place = crate::place_compound::Compound::chosen(env!("CARGO_PKG_VERSION")).unwrap();
        for r in m.seats() {
            let _ = crate::place::Place::stop(&place, &crate::place::Seat::new(&r.seat.0));
        }
        m.stop();
    }

    /// `wsp-1045`: a piece's seat is told, in its order, what was sent back
    /// while its rework piece was already open.
    #[test]
    fn a_piece_spawn_records_the_send_back_its_order_carried() {
        use crate::repair::tests::Inproc;
        let env = util::isolated("spawn-piece-owed");
        for k in ["WSP_BACKEND_WORKSPACE_ID", "WSP_BACKEND_PANE_ID", "WSP_SEAT_ID"] {
            std::env::remove_var(k);
        }
        let store = Store::at(env.home(), env.state());
        store.ensure_dirs().unwrap();
        let _inproc = Inproc;
        rooted(&store, "p");
        let mut t = Task::new("p-1", "p-1");
        t.project = Some("p".into());
        t.set_status(crate::model::Status::Doing);
        let done = crate::pieces::Piece { state: crate::pieces::State::Done, ..crate::pieces::Piece::pending(1, "build", 1) };
        crate::pieces::write(&mut t, &crate::pieces::Record { pieces: vec![done], ..Default::default() });
        for text in ["the first thing owed", "the second thing owed"] {
            crate::verification::send_back(&mut t, crate::util::now_iso(), "the verifier blocked", None, text, None);
            store.save_task(&t).unwrap();
            crate::verification::deliver_unless_reworked(&store, "p-1", text);
            t = store.find_task("p-1").unwrap();
        }
        let owed = || crate::repair::undelivered_reason(&store.find_task("p-1").unwrap());
        assert!(owed().is_some_and(|o| o.contains("the second thing owed")), "{:?}", owed());

        let (code, m) = on_a_fake_manager(&env, &store, |_| {
            spawn(&store, &Args::synth("spawn", &["p-1"], &[("agent", "true"), ("piece", "2"), ("no-tree", "true")]))
        });
        let log = store.find_task("p-1").unwrap().section("Log").unwrap_or_default();
        assert_eq!(code, 0, "{log}");
        assert!(owed().is_none(), "{log}");
        let place = crate::place_compound::Compound::chosen(env!("CARGO_PKG_VERSION")).unwrap();
        for r in m.seats() {
            let _ = crate::place::Place::stop(&place, &crate::place::Seat::new(&r.seat.0));
        }
        m.stop();
    }

    /// **`wsp-041`: both rotations open the successor through the Host `wsp
    /// spawn` does.** `wsp-036` moved a governor reseat onto [`spawn_backend`];
    /// `rotate` and the run's rotation still named [`backend`], so under
    /// `WSP_HOST=manager` a rotated governor's successor started on the
    /// in-process host, out of the manager's journal and out of `wip`. Here a
    /// governor is seated through a loopback manager (`wsp spawn --govern`),
    /// the run's rotation replaces it, and then the verb, run from that
    /// successor's own seat, replaces the successor: each successor is the
    /// manager's `seat.spawn`, run by it, and read by `wip`'s census. Modelled
    /// on repair's
    /// `a_governor_reseat_under_the_manager_is_its_seat_spawn_and_reads_in_wips_census`,
    /// whose fake compound-sup it runs.
    #[test]
    fn a_rotated_governors_successor_under_the_manager_is_its_seat_spawn_and_reads_in_wips_census() {
        use crate::repair::tests::Inproc;
        let env = util::isolated("rotate-mgr");
        std::env::remove_var("WSP_BACKEND_WORKSPACE_ID");
        std::env::remove_var("WSP_BACKEND_PANE_ID");
        std::env::remove_var("WSP_SEAT_ID");
        let store = Store::at(env.home(), env.state());
        store.ensure_dirs().unwrap();
        let _inproc = Inproc;
        rooted(&store, "p");
        // `wsp-1064`: one open row's title names the scope, so a row lookup on
        // it would find that row. pa1-tell's rotations were keyed `wsp-993/0..2`
        // that way and every one after was refused `Duplicate key`; each
        // rotation here must be a new seat, and the manager must take both.
        let mut titled = Task::new("p's gate also proves the safeguards", "t-993");
        titled.project = Some("p".into());
        store.save_task(&titled).unwrap();
        assert_eq!(store.find_task("p").map(|t| t.id), Some("t-993".to_string()), "the premise: the scope's name finds the row");

        let ended = std::cell::RefCell::new(Vec::<String>::new());
        let end = |scope: &str| -> Result<(), String> {
            ended.borrow_mut().push(scope.to_string());
            Ok(())
        };
        let pane = || store.governors()["p"]["pane"].as_str().unwrap_or_default().to_string();
        let ((first, behalf, own), m) = on_a_fake_manager(&env, &store, |_| {
            // The governor the rotations replace, seated through the manager.
            let code = spawn(&store, &Args::synth("spawn", &[], &[("project", "p"), ("govern", "true")]));
            let first = (code, pane());
            if code != 0 || first.1.is_empty() {
                return (first, (1, String::new()), (1, String::new()));
            }
            // The run's rotation, at a barrier: the predecessor off the record.
            let code = rotate_on_behalf_ending(&store, "p", &end);
            let behalf = (code, pane());
            if code != 0 {
                return (first, behalf, (1, String::new()));
            }
            // The verb, from the seat it hands over.
            std::env::set_var("WSP_SEAT_ID", &behalf.1);
            let code = rotate_ending(&store, &Args::synth("govern", &["p"], &[("rotate", "true")]), &end);
            std::env::remove_var("WSP_SEAT_ID");
            (first, behalf, (code, pane()))
        });
        let exec = env.path("x");
        let said = || {
            let read = |p: std::path::PathBuf| std::fs::read_to_string(p).unwrap_or_default();
            format!("handover.log:\n{}\nmanager.log:\n{}", read(store.handover_log()), read(m.log_path()))
        };
        assert_eq!(first.0, 0, "the governor was seated: {}", said());
        assert_eq!(behalf.0, 0, "the run's rotation seated a successor: {}", said());
        assert_eq!(own.0, 0, "the verb's rotation seated a successor: {}", said());
        assert!(first.1 != behalf.1 && behalf.1 != own.1, "each rotation moved the seat: {first:?} {behalf:?} {own:?}");
        let row = store.task("t-993").unwrap();
        assert!(!row.render().contains("claimed by pane"), "no rotation seated itself on the titled row:\n{}", row.render());
        assert_eq!(*ended.borrow(), vec!["p".to_string(), "p".to_string()], "each predecessor's ending was arranged");

        let spawns = std::fs::read_to_string(exec.join(wsp_manager::seats::RUN_DIR).join("spawns")).unwrap_or_default();
        // The census dials the manager and a dial the loaded box answers past its
        // second reads no seats: read again until both are in it (a minute's cap).
        let census_deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        let reading = loop {
            let r = wsp_wire::host_tcp::census(&store.state, env!("CARGO_PKG_VERSION"));
            if (r.rows.contains_key(&behalf.1) && r.rows.contains_key(&own.1)) || std::time::Instant::now() > census_deadline {
                break r;
            }
            std::thread::sleep(std::time::Duration::from_millis(500));
        };
        for (who, seat) in [("the run's rotation", &behalf.1), ("the verb", &own.1)] {
            // The manager took the seat.spawn and forked it: it runs the seat.
            assert!(spawns.lines().any(|l| l.starts_with(&format!("{seat} "))), "{who}: the manager forked {seat}: {spawns:?}");
            assert!(m.seats().iter().any(|s| &s.seat.0 == seat), "{who}: the manager runs {seat}: {:?}", m.seats());
            // And `wip`'s census, which asks the manager, reads it.
            assert!(reading.rows.contains_key(seat), "{who}: wip's census reads {seat}: {:?}", reading.rows.keys().collect::<Vec<_>>());
        }

        // Every seat ended through the manager, as `wsp despawn` would.
        let place = crate::place_compound::Compound::chosen(env!("CARGO_PKG_VERSION")).unwrap();
        for seat in [&first.1, &behalf.1, &own.1] {
            let _ = crate::place::Place::stop(&place, &crate::place::Seat::new(seat));
        }
        m.stop();
    }

    /// A process standing in a seat's tree, writing into it while it lives:
    /// what [`take_tree`] reads and stops (`wsp-085`). `stubborn` outlives
    /// every signal; `late` is not there at first and starts writing during
    /// the removal.
    struct Writer {
        dir: std::path::PathBuf,
        alive: std::cell::Cell<bool>,
        stubborn: bool,
        late: bool,
        signalled: std::cell::RefCell<Vec<u32>>,
    }

    const WRITER: u32 = 4242;

    impl Writer {
        fn new(tag: &str, alive: bool, stubborn: bool, late: bool) -> Writer {
            let dir = std::env::temp_dir().join(format!("wsp-085-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(dir.join("src")).unwrap();
            std::fs::write(dir.join("src/lib.rs"), "").unwrap();
            Writer { dir, alive: std::cell::Cell::new(alive), stubborn, late, signalled: std::cell::RefCell::new(Vec::new()) }
        }

        /// What `cmd_checkout::remove` does — every removal tried, none of
        /// it answered — with this writer putting a file back while it lives.
        fn discard(&self) -> Tree {
            let _ = std::fs::remove_dir_all(&self.dir);
            if self.late {
                self.alive.set(true);
            }
            if self.alive.get() {
                std::fs::create_dir_all(self.dir.join("target")).unwrap();
                std::fs::write(self.dir.join("target/out.log"), "still writing").unwrap();
            }
            Tree::Removed { path: util::contract(&self.dir), kept: None }
        }
    }

    impl InTree for Writer {
        fn left_in(&self, dir: &std::path::Path) -> Vec<u32> {
            match self.alive.get() && dir == self.dir {
                true => vec![WRITER],
                false => Vec::new(),
            }
        }
        fn end(&self, pids: &[u32]) -> (Vec<u32>, Vec<u32>) {
            self.signalled.borrow_mut().extend_from_slice(pids);
            if !self.stubborn {
                self.alive.set(false);
            }
            (pids.to_vec(), Vec::new())
        }
    }

    /// The first done-when item of `wsp-085`: a process still writing in a
    /// seat's tree is stopped by the end **before** the tree is removed, and the
    /// tree is gone afterwards.
    #[test]
    fn a_process_still_writing_in_a_seat_tree_is_stopped_before_the_tree_is_removed() {
        let w = Writer::new("writes", true, false, false);
        let saw_alive = std::cell::Cell::new(None);
        let discard = || {
            saw_alive.set(Some(w.alive.get()));
            w.discard()
        };
        let (tree, said) = take_tree(&w.dir, &discard, &w, true);
        assert_eq!(*w.signalled.borrow(), vec![WRITER], "the writer is signalled");
        assert_eq!(saw_alive.get(), Some(false), "and stopped before the removal began");
        assert!(matches!(tree, Tree::Removed { .. }), "the tree reads removed");
        assert!(!w.dir.exists(), "and is gone");
        assert!(said.iter().any(|l| l.contains("before removing it") && l.contains("TERM 4242")), "{said:?}");
    }

    /// One that starts writing during the removal is ended after it, and the
    /// remnant it wrote is removed: a `Removed` tree whose directory is still
    /// there is the failure `cmd_checkout::remove` does not report.
    #[test]
    fn a_process_that_writes_during_the_removal_is_ended_and_its_remnant_removed() {
        let w = Writer::new("late", false, false, true);
        let (tree, said) = take_tree(&w.dir, &|| w.discard(), &w, true);
        assert_eq!(*w.signalled.borrow(), vec![WRITER]);
        assert!(matches!(tree, Tree::Removed { .. }) && !w.dir.exists(), "the remnant went too");
        assert!(said.iter().any(|l| l.contains("during its removal") && l.contains("4242")), "{said:?}");
    }

    /// One that will not stop: the tree is kept, and why names the pid that
    /// holds it — not a bare "Directory not empty".
    #[test]
    fn a_tree_held_by_a_process_that_will_not_stop_is_kept_naming_its_pid() {
        let w = Writer::new("stubborn", true, true, false);
        // A remnant that cannot be removed: a read-only directory under it.
        let (tree, said) = take_tree(&w.dir, &|| {
            let t = w.discard();
            let locked = w.dir.join("target");
            let _ = std::fs::write(locked.join("held"), "");
            let mut perm = std::fs::metadata(&locked).unwrap().permissions();
            perm.set_readonly(true);
            std::fs::set_permissions(&locked, perm).unwrap();
            t
        }, &w, true);
        let locked = w.dir.join("target");
        let mut perm = std::fs::metadata(&locked).unwrap().permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        perm.set_readonly(false);
        std::fs::set_permissions(&locked, perm).unwrap();
        let _ = std::fs::remove_dir_all(&w.dir);
        match tree {
            Tree::Kept { why, .. } => assert!(why.contains("pid 4242 still writes in it"), "{why}"),
            _ => panic!("a tree that would not go reads kept"),
        }
        assert!(said.iter().any(|l| l.starts_with("kept ") && l.contains("4242")), "{said:?}");
    }

    /// What runs in a tree another seat still stands in is that seat's: not
    /// read, not signalled.
    #[test]
    fn what_runs_in_a_tree_another_seat_stands_in_is_not_stopped() {
        let w = Writer::new("shared", true, false, false);
        let (_, said) = take_tree(&w.dir, &|| Tree::Kept { path: util::contract(&w.dir), why: "cpd-9 is standing in it".into() }, &w, false);
        assert!(w.signalled.borrow().is_empty() && said.is_empty(), "{said:?}");
        let _ = std::fs::remove_dir_all(&w.dir);
    }
}

/// Moved from `repair`'s tests (wsp-543): they call seats code, above the engine.
#[cfg(test)]
mod from_repair {
    use crate::repair::*;
    use crate::repair::tests::*;
    use crate::util;
    use crate::model::Status;

    /// **A seat on a backend pane, read by the real fleet** (`wsp-148`, live on
    /// 2026-10-06). backend is out of the picture, and while the fleet still asked
    /// it, its `Unreachable` made every such seat `Unreadable` — so compound,
    /// jolt-app and wsp sat dead with nothing coming to fill them. Compound has
    /// no record of the pane, which is a fact, and the seat reads `gone`.
    #[test]
    fn a_seat_on_a_backend_pane_reads_gone_to_the_real_fleet() {
        crate::cycle::install_seats(&crate::cmd_spawn::Fleet);
        let (_env, store) = in_flight("seat-backend-pane");
        store.set_governor(
            "run",
            serde_json::json!({
                "last": {
                    "pane": "w8K:p1", "workspace": "w8K", "kind": "claude",
                    "host": util::hostname(), "since": "2026-08-25T22:31:09Z",
                },
                "vacated": "2026-08-29T11:51:45Z",
            }),
        );
        assert_eq!(reading(&store, crate::cycle::seats(), "run"), Occupancy::Vacant("gone"));
        let _ = std::fs::remove_dir_all(&store.root);
    }

    /// `wsp-344`: a claim whose seat the manager reports absent is released on
    /// the next tick, with the reason on the row; a seat that is there, a far
    /// seat (a machine that is gone is `--lost`'s), a claim younger than a
    /// minute and a seat nobody can read keep theirs.
    #[test]
    fn a_gone_seats_claim_is_released_on_the_next_tick_with_a_line_on_the_row() {
        /// Absence is scripted; the release is the real fleet's.
        struct GoneThenReal(Absent);
        impl crate::cycle::Seats for GoneThenReal {
            fn state(&self, seat: &str) -> Option<crate::place::State> {
                self.0.state(seat)
            }
            fn absent(&self, seat: &str) -> bool {
                self.0.absent(seat)
            }
            fn release_gone(&self, store: &crate::store::Store, row: &str, seat: &str, why: &str) -> bool {
                crate::cycle::Seats::release_gone(&super::Fleet, store, row, seat, why)
            }
        }
        crate::cycle::install_seats(&crate::cmd_spawn::Fleet);
        let (_env, store) = in_flight("gone-seat-claim");
        for (id, seat) in [("m-far", "cpd-8@mb"), ("m-young", "cpd-3"), ("m-here", "cpd-4")] {
            member(&store, id, Status::Doing);
            claim(&store, id, seat);
        }
        let rec = store.state.join(crate::place_compound::SEATS).join("cpd-8@mb");
        std::fs::create_dir_all(&rec).unwrap();
        std::fs::write(rec.join("seat.json"), r#"{"machine":"mb"}"#).unwrap();
        store.set_claim("m-young", serde_json::json!({ "workspace": "cpd-3", "claimed_at": util::now_iso() }));
        // A claim no binding stands for is still a claim.
        member(&store, "m-bare", Status::Doing);
        store.set_claim("m-bare", serde_json::json!({ "agent_id": "a-bare" }));
        store.set_agent("a-bare", serde_json::json!({ "seat": "cpd-2" }));

        let gone = Absent(["cpd-1", "cpd-2", "cpd-8@mb", "cpd-3"].map(String::from).to_vec());
        tick(&store, &GoneThenReal(gone), &mut Pass::new());

        let claims = store.claims();
        assert!(!claims.contains_key("m-1"), "the gone seat's claim is released");
        assert!(!store.bindings().contains_key("cpd-1"), "and its binding");
        let log = store.task("m-1").unwrap().section("Log").unwrap_or_default();
        assert!(log.contains("released") && log.contains("its seat cpd-1 is gone"), "{log}");
        assert_eq!(store.task("m-1").unwrap().status(), Status::Doing, "the row's status is not this pass's");
        assert!(!claims.contains_key("m-bare"), "the claim with no binding is released too");
        let bare = store.task("m-bare").unwrap().section("Log").unwrap_or_default();
        assert!(bare.contains("its seat cpd-2 is gone"), "{bare}");
        assert!(claims.contains_key("m-far"), "a far seat keeps --lost's path");
        assert!(claims.contains_key("m-young"), "a claim made a moment ago is not judged on the seat table yet");
        assert!(claims.contains_key("m-here"), "a seat no backend calls absent keeps its claim");
        assert!(stamped().iter().any(|l| l.contains("claim(s) whose seat is gone, released:") && l.contains("m-1 (cpd-1)")));
    }
}
